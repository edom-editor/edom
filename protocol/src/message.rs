//! Typed messages (docs/reference/protocol.md sections 4 to 9) and their s-expression encoding.

use std::fmt;

use crate::sexp::Sexp;

// The queries and the operations of a batch are generated from the catalogue
// (api/catalogue/*.sexp, decision 0183): `cargo run -p edom-catalogue` writes gen.rs.
#[rustfmt::skip]
mod gen;
pub use gen::{Op, Query};

/// The protocol version this crate implements.
pub const PROTOCOL_VERSION: i64 = 29;

/// The oldest version the core still accepts in `hello` (section 5). Version 4 only adds
/// requests a version 3 runtime never sends and notifications about processes such a
/// runtime never started, so a version 3 runtime is served as it was. Version 5 adds
/// fields an older runtime leaves out and messages it never sends; `grant` is sent only to
/// a version 5 runtime. Version 6 adds optional fields, `label-key` and `message`, and
/// `run-command` outside an invoke, none of which an older runtime sends.
pub const MIN_PROTOCOL_VERSION: i64 = 3;

/// The one hook event: a transaction was logged.
pub const AFTER_CHANGE: &str = "after-change";

pub type BufferId = u64;
/// The id of a node of the tree. A buffer's id is the id of its text leaf.
pub type NodeId = u64;
pub type InvokeId = u64;
pub type RequestId = u64;

/// Effect class of a command (section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    Pure,
    Local,
    Reversible,
    External,
}

impl Effect {
    pub const ALL: [Effect; 4] = [
        Effect::Pure,
        Effect::Local,
        Effect::Reversible,
        Effect::External,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Pure => "pure",
            Effect::Local => "local",
            Effect::Reversible => "reversible",
            Effect::External => "external",
        }
    }

    pub fn parse(name: &str) -> Option<Effect> {
        Effect::ALL.into_iter().find(|e| e.as_str() == name)
    }

    /// The place of the class in the one order of section 8, weakest first:
    /// `pure < local < reversible < external`.
    pub fn strength(self) -> u8 {
        match self {
            Effect::Pure => 0,
            Effect::Local => 1,
            Effect::Reversible => 2,
            Effect::External => 3,
        }
    }

    /// Whether a command of this class may cause what a command of class `inner` causes:
    /// `inner` is no stronger than `self`. This is the rule `run-command` and
    /// `create-buffer` apply.
    pub fn permits(self, inner: Effect) -> bool {
        inner.strength() <= self.strength()
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who made a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TxnSource {
    #[default]
    User,
    Native,
    Lisp,
    /// The text came from the buffer's file: `revert-buffer`, or auto-revert after the file
    /// changed on disk (version 19, FILES-0016). Sent as `native` to an older runtime.
    Disk,
}

impl TxnSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TxnSource::User => "user",
            TxnSource::Native => "native",
            TxnSource::Lisp => "lisp",
            TxnSource::Disk => "disk",
        }
    }

    pub fn parse(name: &str) -> Option<TxnSource> {
        [
            TxnSource::User,
            TxnSource::Native,
            TxnSource::Lisp,
            TxnSource::Disk,
        ]
        .into_iter()
        .find(|s| s.as_str() == name)
    }
}

/// A protocol value: integer, string, boolean or list of values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Str(String),
    Bool(bool),
    List(Vec<Value>),
}

impl Value {
    /// The empty list, used for "absent".
    pub fn nil() -> Value {
        Value::List(Vec::new())
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Value::List(items) if items.is_empty())
    }

    pub fn to_sexp(&self) -> Sexp {
        match self {
            Value::Int(n) => Sexp::Int(*n),
            Value::Str(s) => Sexp::Str(s.clone()),
            Value::Bool(b) => Sexp::Bool(*b),
            Value::List(items) => Sexp::List(items.iter().map(Value::to_sexp).collect()),
        }
    }

    pub fn from_sexp(sexp: &Sexp) -> Result<Value, String> {
        match sexp {
            Sexp::Int(n) => Ok(Value::Int(*n)),
            Sexp::Str(s) => Ok(Value::Str(s.clone())),
            Sexp::Bool(b) => Ok(Value::Bool(*b)),
            Sexp::List(items) => items
                .iter()
                .map(Value::from_sexp)
                .collect::<Result<_, _>>()
                .map(Value::List),
            Sexp::Sym(s) => Err(format!("symbol {s} is not a value")),
        }
    }
}

/// An error carried in `reply` or `done`: a kind (section 11) and a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError {
    pub kind: String,
    pub message: String,
}

impl WireError {
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> WireError {
        WireError {
            kind: kind.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for WireError {}

/// Error kinds of section 11.
pub mod error_kind {
    pub const BAD_MESSAGE: &str = "bad-message";
    pub const UNKNOWN_BUFFER: &str = "unknown-buffer";
    pub const UNKNOWN_COMMAND: &str = "unknown-command";
    pub const UNKNOWN_LAYER: &str = "unknown-layer";
    pub const BAD_KEY: &str = "bad-key";
    pub const OUT_OF_RANGE: &str = "out-of-range";
    /// An `ops` batch named a base revision that is not the buffer's revision any more.
    pub const STALE: &str = "stale";
    /// A reply would not fit a frame.
    pub const TOO_LARGE: &str = "too-large";
    /// A node id that names nothing (also used by the core's tree).
    pub const UNKNOWN_NODE: &str = "unknown-node";
    /// A hook event the core does not emit.
    pub const UNKNOWN_EVENT: &str = "unknown-event";
    /// The `done` of an invoke that was cancelled.
    pub const CANCELLED: &str = "cancelled";
    /// `run-command` or `create-buffer` asked for more than the calling command's effect
    /// class permits.
    pub const EFFECT_DENIED: &str = "effect-denied";
    /// A request named an invoke that is not running.
    pub const NOT_RUNNING: &str = "not-running";
    /// `run-command` named a buffer that is not the current buffer.
    pub const NOT_CURRENT: &str = "not-current";
    /// `run-command` would nest Lisp commands deeper than the limit.
    pub const TOO_DEEP: &str = "too-deep";
    /// A process request named a process that is not running, or not this connection's.
    pub const UNKNOWN_PROCESS: &str = "unknown-process";
    /// `process-start` named a program that cannot be found.
    pub const NO_PROGRAM: &str = "no-program";
    /// The capability check refused to run a program.
    pub const PROCESS_DENIED: &str = "process-denied";
    /// A program could not be started, or written to, for another reason.
    pub const PROCESS_FAILED: &str = "process-failed";
    /// `call` named no function of the registry (version 26).
    pub const UNKNOWN_FUNCTION: &str = "unknown-function";
    /// A function that answers later was called by code that cannot wait
    /// (`Ed::call_sync`, docs/design/package-model.md §2.4).
    pub const NOT_SYNC: &str = "not-sync";
}

/// Where a command was defined: file and 1-based line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLoc {
    pub file: String,
    pub line: u32,
}

impl fmt::Display for SourceLoc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// The `invoke` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invoke {
    pub id: InvokeId,
    pub command: String,
    pub args: Vec<Value>,
    pub buffer: BufferId,
    pub point: u64,
    /// The length of the buffer's text when the invoke was sent.
    pub point_max: u64,
    /// The buffer's revision when the invoke was sent.
    pub rev: u64,
    /// The focused node: the buffer's leaf, or the node of a page that point is in.
    pub focus: NodeId,
    pub prefix_arg: Option<i64>,
    pub deadline_ms: u64,
    /// The `run-command` request this invoke serves: the runtime runs it while the command
    /// that sent that request waits for the reply. `None` for an invoke from a key.
    pub request: Option<RequestId>,
    /// The advice to run around the command (version 13, decision 0060): the runtime's
    /// handler ids, outermost first. Empty for a command run as it is defined. With advice
    /// the runtime runs the command's own definition innermost: a Lisp command's body, or
    /// a `run-command` with `original` for a native one.
    pub advice: Vec<u64>,
    /// The principals other than the owner the invoke runs for (version 22,
    /// spec/security/principals.md#R62, R66): empty for the owner's own chain. What the
    /// command's code leaves behind (hook functions, timers, process callbacks, threads,
    /// advice) keeps them, and the requests it makes later name them (`chain`).
    pub chain: Vec<String>,
    /// It calls the function `command` of the registry, not a command (version 26, decision
    /// 0184): the runtime runs the function it defined with that name, and `done` carries
    /// its value. Sent only to a runtime of version 26 or later, the only one that defines
    /// functions.
    pub function: bool,
}

/// What a logged transaction was: new changes, or an undo or redo of earlier ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ChangeKind {
    #[default]
    Edit,
    Undo,
    Redo,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeKind::Edit => "edit",
            ChangeKind::Undo => "undo",
            ChangeKind::Redo => "redo",
        }
    }

    pub fn parse(name: &str) -> Option<ChangeKind> {
        [ChangeKind::Edit, ChangeKind::Undo, ChangeKind::Redo]
            .into_iter()
            .find(|k| k.as_str() == name)
    }
}

/// One change to the tree's structure or to an element's attributes, as a hook reports it:
/// what happened to which node, as the tree is afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeEdit {
    /// `node` is now a child of `parent` (inserted, or put back by undo or redo).
    Inserted { node: NodeId, parent: NodeId },
    /// `node`, with everything below it, left `parent`.
    Removed { node: NodeId, parent: NodeId },
    /// `node` moved; it is now a child of `parent`.
    Moved { node: NodeId, parent: NodeId },
    /// Attribute `name` of `node` was set, changed or removed.
    Attr { node: NodeId, name: String },
}

/// Transaction summary carried by `hook`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TxnSummary {
    /// The buffer the transaction belongs to: the one whose text changed, or the one whose
    /// document holds the nodes that changed. 0 when the nodes are in no buffer's document.
    pub buffer: BufferId,
    /// That buffer's revision afterwards (0 without a buffer).
    pub rev: u64,
    pub source: TxnSource,
    pub kind: ChangeKind,
    /// How many changes to text and text properties the transaction made.
    pub changes: u64,
    /// The changes to the tree it made, in order.
    pub tree: Vec<TreeEdit>,
}

/// What a hook's functions run as (version 16, decision 0121): the invoke the core made
/// for this run of the hook, which the runtime names in its requests and answers with
/// `done`, and the buffer that is current while they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookRun {
    pub invoke: InvokeId,
    pub buffer: BufferId,
}

impl HookRun {
    fn fields(run: &Option<HookRun>) -> Vec<Sexp> {
        match run {
            None => Vec::new(),
            Some(run) => vec![
                field("invoke", [uint(run.invoke)]),
                field("buffer", [uint(run.buffer)]),
            ],
        }
    }

    fn decode(f: &Fields<'_>) -> Res<Option<HookRun>> {
        if !f.has("invoke") {
            return Ok(None);
        }
        Ok(Some(HookRun {
            invoke: f.uint("invoke")?,
            buffer: f.uint("buffer")?,
        }))
    }
}

/// Messages sent by the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreToLisp {
    Welcome {
        protocol: i64,
    },
    Invoke(Invoke),
    Reply {
        id: RequestId,
        result: Result<Value, WireError>,
    },
    Hook {
        event: String,
        txn: TxnSummary,
        /// The handlers to run (version 11: the runtime subscribed each with `subscribe`'s
        /// `handler`); `None` for a runtime that subscribed to the whole event.
        handlers: Option<Vec<u64>>,
        /// The invoke the handlers run as, and their current buffer (version 16).
        run: Option<HookRun>,
    },
    /// A named event happened (version 11, decision 0056): run these handlers with these
    /// arguments. Sent as `hook`, with `handlers` and `args` where `after-change` has `txn`.
    Event {
        event: String,
        handlers: Vec<u64>,
        args: Vec<Value>,
        /// The invoke the handlers run as, and their current buffer (version 16).
        run: Option<HookRun>,
    },
    /// Ask the runtime to stop an invoke that has not answered `done` yet.
    Cancel {
        id: InvokeId,
    },
    /// A process the runtime started printed `data` on `stream` (version 4).
    ProcessOutput {
        process: ProcessId,
        stream: ProcessStream,
        data: String,
    },
    /// A process the runtime started ended; `code` is `None` when a signal ended it
    /// (version 4). Nothing more comes for it.
    ProcessExit {
        process: ProcessId,
        code: Option<i64>,
    },
    /// The owner granted `package` what `kind` and `target` name (version 5): for one use
    /// unless `always`. Kinds `net` (a host) and `file` (a directory); the runtime holds
    /// the packages it loaded with `--package` to them.
    Grant {
        package: String,
        kind: String,
        target: String,
        always: bool,
    },
    /// The global value of a setting the runtime defined changed (version 10, decision
    /// 0055): a notification, so that an Elisp option's variable follows it.
    Setting {
        name: String,
        value: Value,
    },
    /// Which of the runtime's advice does not run now (version 13, decision 0060): the
    /// handlers added by a file whose package is disabled. A notification, sent when that
    /// set changes; the runtime skips them where it applies advice itself (on its own
    /// functions), as the core leaves them out of `invoke`'s `advice`.
    AdviceState {
        inactive: Vec<u64>,
    },
    /// Load a package that `use-package` fetched and the owner trusted (version 13,
    /// decision 0065): `main` in `dir` as the guarded package `name`, with only the files
    /// `files` lists (a path relative to `dir` and its SHA-256), each checked against its
    /// digest when it is read. `grants` are the network and file grants it holds now, as
    /// `grant` would send them. The runtime answers `package-loaded`.
    LoadPackage {
        name: String,
        dir: String,
        main: String,
        files: Vec<(String, String)>,
        grants: Vec<(String, String)>,
    },
    /// Package `name` has loaded in the other runtime, the sandbox of guarded packages
    /// (version 20, SEC-0150): run the init files' `#:config` code for it, which this
    /// runtime holds, as `load-package` would have once it loaded, then answer
    /// `package-loaded` for it. The core says the package loaded only then.
    RunConfig {
        name: String,
    },
}

/// Names a process the core runs for the runtime.
pub type ProcessId = u64;

/// A child's output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessStream {
    Stdout,
    Stderr,
}

impl ProcessStream {
    pub fn as_str(self) -> &'static str {
        match self {
            ProcessStream::Stdout => "stdout",
            ProcessStream::Stderr => "stderr",
        }
    }

    pub fn parse(name: &str) -> Option<ProcessStream> {
        match name {
            "stdout" => Some(ProcessStream::Stdout),
            "stderr" => Some(ProcessStream::Stderr),
            _ => None,
        }
    }
}

/// A description of a subtree to build: what `insert-node` carries and what a parser hands
/// the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeSpec {
    Element {
        /// The local name.
        name: String,
        attrs: Vec<(String, String)>,
        children: Vec<NodeSpec>,
    },
    /// A text leaf.
    Text(String),
}

/// How an operation names a node: by id, or as the node the `index`-th `insert-node` of the
/// same batch created (0-based), so a batch can build on what it has just inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeRef {
    Id(NodeId),
    New(u64),
}

impl From<NodeId> for NodeRef {
    fn from(id: NodeId) -> NodeRef {
        NodeRef::Id(id)
    }
}

impl Op {
    /// Whether the operation acts on the tree rather than on the text, point or properties
    /// of the batch's buffer.
    pub fn is_tree_op(&self) -> bool {
        matches!(
            self,
            Op::SetPosition { .. }
                | Op::InsertNode { .. }
                | Op::RemoveNode { .. }
                | Op::MoveNode { .. }
                | Op::SetAttr { .. }
        )
    }
}

/// Which elements an `elements` query selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementMatch {
    /// Elements whose role is one of these names (`"link"`, `"heading"`, ...).
    Role(Vec<String>),
    /// Elements whose local name is one of these.
    Tag(Vec<String>),
}

/// What advice is on (version 13, decision 0060).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdviceKind {
    /// A command, native or Lisp: the core runs the advice around every invocation.
    Command,
    /// A function of the runtime's own: the runtime runs the advice.
    Function,
}

impl AdviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AdviceKind::Command => "command",
            AdviceKind::Function => "function",
        }
    }

    pub fn parse(name: &str) -> Option<AdviceKind> {
        match name {
            "command" => Some(AdviceKind::Command),
            "function" => Some(AdviceKind::Function),
            _ => None,
        }
    }
}

/// Messages sent by the Lisp runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LispToCore {
    Hello {
        protocol: i64,
        runtime: String,
    },
    Ready,
    /// `result` is the command's or function's value (version 26); `(ok)`, what an older
    /// runtime sends, is nil.
    Done {
        id: InvokeId,
        result: Result<Value, WireError>,
    },
    Ops {
        id: RequestId,
        invoke: Option<InvokeId>,
        buffer: BufferId,
        /// The revision the buffer must still have for the batch to apply.
        base: Option<u64>,
        ops: Vec<Op>,
        /// The package whose code made the batch (version 21): the core applies it for
        /// that package's principal when it is not the owner's, and for nobody's when no
        /// package and no invoke prove whose it is (spec/security/principals.md#R57).
        package: Option<String>,
    },
    /// Ask for `hook` messages for an event. Version 11 names the handler (the runtime's
    /// id for it), its function's name and the file that added it: the core then sends the
    /// event to that handler alone, while the file's package is enabled.
    Subscribe {
        id: RequestId,
        event: String,
        handler: Option<u64>,
        function: Option<String>,
        package: Option<String>,
        /// The buffer a local hook belongs to (version 13, decision 0062: Emacs's `LOCAL`
        /// argument): the handler runs only for that buffer's events, and goes with it.
        buffer: Option<BufferId>,
    },
    /// A minor mode the file being loaded defines (version 11, decision 0057:
    /// `define-minor-mode`): the core makes its command, setting and hook.
    DefineMode {
        id: RequestId,
        name: String,
        doc: String,
        global: bool,
        lighter: Option<String>,
        layer: Option<String>,
        source: SourceLoc,
        package: Option<String>,
        /// The mode has a body (version 16, decision 0123): turning it on or off runs the
        /// runtime's `run-mode-body` as the rest of the command that did.
        body: bool,
        /// A global mode that is on once it is defined (version 16, Emacs's `:init-value`).
        init_value: bool,
    },
    /// Stop sending an event to a handler (version 11, `remove-hook`).
    Unsubscribe {
        id: RequestId,
        handler: u64,
    },
    /// Advice on `name` (version 13, decision 0060: `advice-add`). For a command, native
    /// or Lisp, the core sends `handler` in the `advice` of every invoke of it while the
    /// file `package` is enabled; for a function of the runtime's own (`kind` `function`)
    /// it only records it, for describe and for `advice-state`. `how` is Emacs's
    /// combinator without the colon: `around`, `before`, `after`, `override`.
    Advise {
        id: RequestId,
        name: String,
        kind: AdviceKind,
        how: String,
        handler: u64,
        /// The advice function's name as Lisp prints it, for describe-command.
        function: Option<String>,
        package: Option<String>,
        /// Emacs's `depth` property (version 14, decision 0077): from -100, outermost, to
        /// 100, innermost; 0 when absent. Among advice of one depth the newest is outermost.
        depth: i64,
        /// The invoke whose code asks, when it runs inside one: the principal the request is
        /// for is the invoke's (spec/security/principals.md#R48), not only the package named.
        invoke: Option<InvokeId>,
        /// Emacs's `name` property (version 27, decision 0185): the same package's advice
        /// of that name on the same name is replaced by this one.
        label: Option<String>,
        /// Where the advice was added, `FILE:LINE` (version 27), for describe-function.
        source: Option<String>,
    },
    /// Take advice back (version 13, `advice-remove`). Answered with whether it was there.
    Unadvise {
        id: RequestId,
        handler: u64,
    },
    /// A major mode the file being loaded defines (version 13, decision 0061:
    /// `define-derived-mode`): the core makes its command and its hook `NAME-hook`.
    DefineDerivedMode {
        id: RequestId,
        name: String,
        /// The mode it derives from; `None` derives from nothing (Emacs's `nil` parent).
        parent: Option<String>,
        doc: String,
        /// What the mode line says (Emacs's `mode-name`); empty for its name (`Toy`).
        mode_name: String,
        layer: Option<String>,
        source: SourceLoc,
        package: Option<String>,
        /// The mode has a body (version 14, decision 0078): turning a buffer to it runs
        /// the runtime's `run-mode-body` as part of the command that does.
        body: bool,
    },
    /// Read an answer in the minibuffer for a running command (version 14, decision
    /// 0075: Emacs's `read-from-minibuffer`, `completing-read`, `y-or-n-p`). The reply
    /// comes when the owner answers: `(ok "text")`, or the error kind `quit` when the
    /// prompt is left without an answer (`C-g`). Version 15 (decision 0094): `invoke` may
    /// be `()`, for a hook function, a process callback or an init file, with `package`
    /// the package that asks; and the kinds `secret`, `file`, `directory` and `char`.
    ReadFromMinibuffer {
        id: RequestId,
        invoke: Option<InvokeId>,
        /// The package that asks, outside an invoke (version 15).
        package: Option<String>,
        prompt: String,
        initial: String,
        /// What it completes to, each with an annotation shown beside it.
        candidates: Vec<(String, Option<String>)>,
        require_match: bool,
        /// The history list `M-p` and `M-n` walk and the answer joins (Emacs's `HIST`).
        history: Option<String>,
        /// What the candidates are (`command`, `variable`, ...), for annotators.
        category: Option<String>,
        /// `y-or-n`: `y` and `n` answer at once (Emacs's `y-or-n-p`). Version 15:
        /// `secret` (`read-passwd`: not echoed, kept in no history, blanked from the log),
        /// `file` and `directory` (`read-file-name`, `read-directory-name`: completed as
        /// paths, answered with an absolute path), `char` (`read-char`: the first character
        /// typed answers).
        kind: Option<String>,
        /// For `file` and `directory`: the directory a relative name is in (Emacs's
        /// `DIR`); without it, the default directory of the buffer keys act on.
        dir: Option<String>,
        /// For `file` and `directory`: the answer when the input is left as it started
        /// (Emacs's `DEFAULT-FILENAME`).
        default: Option<String>,
    },
    Query {
        id: RequestId,
        buffer: BufferId,
        query: Query,
        /// The invoke whose code asks (version 20): the core answers for its principal, so
        /// that a guarded package reads a web page only with the owner's grant
        /// (spec/web/browser-security.md#R29). `None` outside an invoke, or from an older
        /// runtime: the owner's (an init file).
        invoke: Option<u64>,
        /// The package whose code asks (version 21), as for `ops`
        /// (spec/security/principals.md#R57).
        package: Option<String>,
    },
    DefineCommand {
        id: RequestId,
        name: String,
        effect: Effect,
        doc: String,
        source: SourceLoc,
        /// The package being loaded or whose command runs, as the runtime knows it
        /// (version 5). The source is the command's claim; the package is the loader's.
        package: Option<String>,
    },
    BindKey {
        id: RequestId,
        layer: String,
        key: String,
        command: String,
        /// What which-key shows for the binding instead of the docstring (version 6).
        label: Option<String>,
        /// The package whose code asks, as the runtime's loader names it (as
        /// `define-command`'s); `None` for the owner's code. A guarded package binds only
        /// in its own keymaps (spec/input/keymaps.md#R90).
        package: Option<String>,
        /// The invoke whose code asks, when it runs inside one: the principal the request is
        /// for is the invoke's (spec/security/principals.md#R48), not only the package named.
        invoke: Option<InvokeId>,
    },
    /// Define a face (Emacs's `defface`, version 18): a name the `face` text property may
    /// take, drawn in colours relative to the theme. Each colour is one string (`#rrggbb`,
    /// or the name of one of the theme's colours: `error`, `keyword`) or two `#rrggbb`, for
    /// light and dark themes; none leaves the attribute to what the face inherits.
    DefineFace {
        id: RequestId,
        name: String,
        doc: String,
        inherit: Option<String>,
        foreground: Vec<String>,
        background: Vec<String>,
        italic: Option<bool>,
        bold: Option<bool>,
        /// The Lisp package whose code defines it, as `define-derived-mode`'s: its faces
        /// are not in force while it is disabled. Left out by an older runtime.
        package: Option<String>,
    },
    /// Name a key sequence of a layer for which-key, a prefix or a binding; `None` takes
    /// the name away (version 6).
    LabelKey {
        id: RequestId,
        layer: String,
        key: String,
        label: Option<String>,
        /// The package whose code asks, as the runtime's loader names it (as
        /// `define-command`'s); `None` for the owner's code. A guarded package binds only
        /// in its own keymaps (spec/input/keymaps.md#R90).
        package: Option<String>,
        /// The invoke whose code asks, when it runs inside one: the principal the request is
        /// for is the invoke's (spec/security/principals.md#R48), not only the package named.
        invoke: Option<InvokeId>,
    },
    /// A package's manifest (version 9, decision 0050): the file being loaded declares
    /// itself a package, listed, enabled and disabled beside the native ones. Its commands
    /// are those whose `package` is `source`.
    DefinePackage {
        id: RequestId,
        /// Its name in the registry.
        name: String,
        /// `lisp` (`#lang control`) or `elisp` (an Elisp library).
        kind: String,
        version: String,
        description: String,
        /// The packages it needs enabled, native or Lisp.
        depends: Vec<String>,
        /// The file, named as the loader names packages: its commands' `package`.
        source: String,
    },
    /// A setting the file being loaded defines (version 10, decision 0055): `define-setting`
    /// in the control Lisp, a `defcustom` of an Elisp library. Inside a package its name is
    /// `package/name`. Answered with its value now.
    DefineSetting {
        id: RequestId,
        name: String,
        /// Its type, as the Lisp writes it: `int`, `(list-of string)`, `(choice "a" "b")`.
        kind: Sexp,
        default: Value,
        doc: String,
        /// Whether a buffer may have its own value.
        local: bool,
        source: SourceLoc,
        /// The file being loaded, as the runtime's loader names it (as `define-command`'s).
        package: Option<String>,
    },
    /// Remove the binding of a key sequence in a layer (version 8), so that what is under it
    /// (a lower layer's binding, or nothing) applies; as Emacs's `(define-key map key nil)`.
    UnbindKey {
        id: RequestId,
        layer: String,
        key: String,
        /// The package whose code asks, as the runtime's loader names it (as
        /// `define-command`'s); `None` for the owner's code. A guarded package binds only
        /// in its own keymaps (spec/input/keymaps.md#R90).
        package: Option<String>,
        /// The invoke whose code asks, when it runs inside one: the principal the request is
        /// for is the invoke's (spec/security/principals.md#R48), not only the package named.
        invoke: Option<InvokeId>,
    },
    /// A line for the echo area and *Messages* (version 6): a notification. With `echo`
    /// false (version 16) it goes to *Messages* only.
    Message {
        text: String,
        echo: bool,
    },
    GcPause {
        us: u64,
        major: bool,
    },
    /// The runtime loaded the package `load-package` named, or failed to (version 13): a
    /// notification. `error` is the kind and message of the failure.
    PackageLoaded {
        name: String,
        error: Option<WireError>,
    },
    /// Run a command by name on behalf of the invoke `invoke`, or, with `None` (version
    /// 6), for an init file while the runtime loads it.
    RunCommand {
        id: RequestId,
        invoke: Option<InvokeId>,
        /// The buffer the command is to run in, which must be current; `None` is the
        /// invoke's buffer.
        buffer: Option<BufferId>,
        command: String,
        args: Vec<Value>,
        prefix_arg: Option<i64>,
        /// The package asking, as the runtime knows it (version 6); what the core goes by
        /// outside an invoke.
        package: Option<String>,
        /// Run the command's own definition, without its advice (version 13): what the
        /// innermost advice of a native command calls.
        original: bool,
    },
    /// Define a function of the export registry (version 26, decision 0184): a cell named
    /// `name` whose home is this runtime, owned by `package`, answered later (`async`,
    /// docs/design/package-model.md §2.4). Its calls reach the runtime as an `invoke` with
    /// `function`.
    DefineFunction {
        id: RequestId,
        name: String,
        doc: String,
        source: SourceLoc,
        /// The class the function's own work is held to; a call holds it to its caller's
        /// as well.
        effect: Effect,
        /// The package being loaded or whose code runs, as for `define-command`.
        package: Option<String>,
    },
    /// Call the function `function` of the export registry with `args` (version 26, decision
    /// 0184), for the invoke `invoke` (`None` outside one: only a function the core answers
    /// at once). Answered with the function's value.
    Call {
        id: RequestId,
        invoke: Option<InvokeId>,
        function: String,
        args: Vec<Value>,
        /// The package whose code asks, as for `run-command`.
        package: Option<String>,
    },
    /// Define a hook of the registry (version 28, package model step 8): `name`, run by
    /// its package with [`LispToCore::RunHook`] and heard in every language (`add-hook`),
    /// its functions called with values named `args`. With `owner_only` only the owner's
    /// code hears it.
    DefineHook {
        id: RequestId,
        name: String,
        doc: String,
        args: Vec<String>,
        owner_only: bool,
        /// The package being loaded or whose code runs, as for `define-function`.
        package: Option<String>,
    },
    /// Run hook `name` with `args` (version 28: Emacs's `run-hook-with-args`): its
    /// functions in every runtime, as a run of the hook. Only the hook's package and the
    /// owner's code run a hook. Answered `#t` once the run is queued.
    RunHook {
        id: RequestId,
        invoke: Option<InvokeId>,
        name: String,
        args: Vec<Value>,
        package: Option<String>,
    },
    /// Answer service `service` with the runtime's function `function` (version 28): a
    /// service the core can wait for (`annotate`); the core calls the function as it calls
    /// any function of the registry, and draws without the answer until it comes.
    ProvideService {
        id: RequestId,
        service: String,
        function: String,
        package: Option<String>,
    },
    /// Set the pushed answer of service `service` for `buffer` (`None`: for every buffer,
    /// a service that is not a buffer's) to `value` (version 28): what the core reads at
    /// once while drawing (`mode-name`, `url-keywords`, ...). nil takes it back.
    ServiceSet {
        id: RequestId,
        invoke: Option<InvokeId>,
        service: String,
        buffer: Option<BufferId>,
        value: Value,
        package: Option<String>,
    },
    /// Make a new buffer that visits no file.
    CreateBuffer {
        id: RequestId,
        invoke: Option<InvokeId>,
        name: String,
        text: String,
        /// Show it in the selected window.
        show: bool,
        /// The package whose code makes it (version 22, spec/security/principals.md#R64).
        package: Option<String>,
    },
    /// The request with id `id`, which follows on the same connection, is made by code
    /// that runs in a chain for `principals` (version 22, spec/security/principals.md#R62,
    /// R66): work an invoke's code left behind (a hook function, a timer, a process
    /// callback, a thread, advice) keeps the chain of the invoke it was made in. A
    /// notification; the core holds that request to each of them as well.
    Chain {
        id: RequestId,
        principals: Vec<String>,
    },
    /// Start a program with piped standard streams (version 4).
    ProcessStart {
        id: RequestId,
        invoke: Option<InvokeId>,
        program: String,
        args: Vec<String>,
        /// The working directory; the editor's when `None`.
        dir: Option<String>,
        /// Set on top of the editor's environment.
        env: Vec<(String, String)>,
        /// The package asking, as the runtime knows it (version 5); used outside an
        /// invoke, where the core has no command to go by.
        package: Option<String>,
    },
    /// A guard of the runtime refused `package` access it was not granted (version 5): a
    /// notification, so that the owner can be asked. `kind` is `net` or `file`.
    AccessRefused {
        package: String,
        kind: String,
        target: String,
    },
    /// Write `data` to a process's standard input (version 4).
    ProcessSend {
        id: RequestId,
        process: ProcessId,
        data: String,
        /// The invoke and the package whose code asks: a process is written to, closed and
        /// killed only for the principal that started it (spec/platform/processes.md#R76).
        invoke: Option<InvokeId>,
        package: Option<String>,
    },
    /// Close a process's standard input (version 4).
    ProcessClose {
        id: RequestId,
        process: ProcessId,
        /// The invoke and the package whose code asks: a process is written to, closed and
        /// killed only for the principal that started it (spec/platform/processes.md#R76).
        invoke: Option<InvokeId>,
        package: Option<String>,
    },
    /// Stop a process (version 4).
    ProcessKill {
        id: RequestId,
        process: ProcessId,
        /// The invoke and the package whose code asks: a process is written to, closed and
        /// killed only for the principal that started it (spec/platform/processes.md#R76).
        invoke: Option<InvokeId>,
        package: Option<String>,
    },
    /// A file the operating system refuses the sandboxed runtime, made by the core for a
    /// guarded package under its `file` grants (version 20, SEC-0150): `op` is `read`
    /// (answered with the bytes as a Latin-1 string), `write` or `append` (`data` the bytes
    /// as a Latin-1 string; answered `#t`), `list` (the names in the directory) or `delete`.
    File {
        id: RequestId,
        op: String,
        path: String,
        data: Option<String>,
        invoke: Option<InvokeId>,
        package: Option<String>,
    },
    /// A page of the web fetched by the core for the principal whose code asks, under its
    /// `net` grants (version 24, SEC-0170): `url` an `http:` or `https:` URL, fetched with
    /// `GET`, every redirect checked as the URL was. Answered `(URL CONTENT-TYPE BODY)`:
    /// the URL after redirects, the `Content-Type` or `#f`, and the body's bytes as a
    /// Latin-1 string.
    Net {
        id: RequestId,
        url: String,
        invoke: Option<InvokeId>,
        package: Option<String>,
    },
}

impl LispToCore {
    /// Every package name the message claims as its maker's (a `package` field, a
    /// manifest's `source`, a guard's refusal): what the host checks against the connection
    /// it came on (spec/security/principals.md#R69).
    pub fn package_claims(&self) -> Vec<&str> {
        fn one(p: &Option<String>) -> Vec<&str> {
            p.as_deref().into_iter().collect()
        }
        match self {
            LispToCore::Ops { package, .. }
            | LispToCore::Subscribe { package, .. }
            | LispToCore::DefineMode { package, .. }
            | LispToCore::Advise { package, .. }
            | LispToCore::DefineDerivedMode { package, .. }
            | LispToCore::ReadFromMinibuffer { package, .. }
            | LispToCore::Query { package, .. }
            | LispToCore::DefineCommand { package, .. }
            | LispToCore::BindKey { package, .. }
            | LispToCore::DefineFace { package, .. }
            | LispToCore::LabelKey { package, .. }
            | LispToCore::DefineSetting { package, .. }
            | LispToCore::UnbindKey { package, .. }
            | LispToCore::RunCommand { package, .. }
            | LispToCore::DefineFunction { package, .. }
            | LispToCore::Call { package, .. }
            | LispToCore::DefineHook { package, .. }
            | LispToCore::RunHook { package, .. }
            | LispToCore::ProvideService { package, .. }
            | LispToCore::ServiceSet { package, .. }
            | LispToCore::CreateBuffer { package, .. }
            | LispToCore::ProcessStart { package, .. }
            | LispToCore::ProcessSend { package, .. }
            | LispToCore::ProcessClose { package, .. }
            | LispToCore::ProcessKill { package, .. }
            | LispToCore::File { package, .. }
            | LispToCore::Net { package, .. } => one(package),
            LispToCore::DefinePackage { source, .. } => vec![source.as_str()],
            LispToCore::AccessRefused { package, .. } => vec![package.as_str()],
            _ => Vec::new(),
        }
    }

    /// The request id, for messages that must be answered with a `reply`.
    pub fn request_id(&self) -> Option<RequestId> {
        match self {
            LispToCore::Ops { id, .. }
            | LispToCore::Query { id, .. }
            | LispToCore::DefineCommand { id, .. }
            | LispToCore::Subscribe { id, .. }
            | LispToCore::Unsubscribe { id, .. }
            | LispToCore::BindKey { id, .. }
            | LispToCore::LabelKey { id, .. }
            | LispToCore::DefineFace { id, .. }
            | LispToCore::UnbindKey { id, .. }
            | LispToCore::DefinePackage { id, .. }
            | LispToCore::DefineSetting { id, .. }
            | LispToCore::DefineMode { id, .. }
            | LispToCore::Advise { id, .. }
            | LispToCore::Unadvise { id, .. }
            | LispToCore::DefineDerivedMode { id, .. }
            | LispToCore::ReadFromMinibuffer { id, .. }
            | LispToCore::RunCommand { id, .. }
            | LispToCore::DefineFunction { id, .. }
            | LispToCore::Call { id, .. }
            | LispToCore::DefineHook { id, .. }
            | LispToCore::RunHook { id, .. }
            | LispToCore::ProvideService { id, .. }
            | LispToCore::ServiceSet { id, .. }
            | LispToCore::CreateBuffer { id, .. }
            | LispToCore::ProcessStart { id, .. }
            | LispToCore::ProcessSend { id, .. }
            | LispToCore::ProcessClose { id, .. }
            | LispToCore::ProcessKill { id, .. }
            | LispToCore::File { id, .. }
            | LispToCore::Net { id, .. } => Some(*id),
            _ => None,
        }
    }
}

/// Why a datum could not be decoded as a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not a list starting with a symbol.
    NotAMessage,
    /// A tag this version does not know. Receivers log and ignore it.
    UnknownTag(String),
    /// A known tag with missing or ill-typed fields. `id` is the message's `id` field when it
    /// could be read, so a `bad-message` reply can still be addressed.
    Malformed {
        tag: String,
        id: Option<u64>,
        reason: String,
    },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::NotAMessage => f.write_str("datum is not a message"),
            DecodeError::UnknownTag(tag) => write!(f, "unknown message tag {tag}"),
            DecodeError::Malformed { tag, reason, .. } => write!(f, "malformed {tag}: {reason}"),
        }
    }
}

impl std::error::Error for DecodeError {}

// ---------------------------------------------------------------------------------------------
// Encoding helpers
// ---------------------------------------------------------------------------------------------

fn field(name: &str, values: impl IntoIterator<Item = Sexp>) -> Sexp {
    let mut items = vec![Sexp::sym(name)];
    items.extend(values);
    Sexp::List(items)
}

fn message(tag: &str, fields: impl IntoIterator<Item = Sexp>) -> Sexp {
    field(tag, fields)
}

fn uint(n: u64) -> Sexp {
    Sexp::Int(i64::try_from(n).expect("wire integer exceeds i64"))
}

fn opt_int(n: Option<i64>) -> Sexp {
    n.map_or_else(Sexp::nil, Sexp::Int)
}

/// `("a" "b")`.
fn pair((a, b): &(String, String)) -> Sexp {
    Sexp::List(vec![Sexp::str(&**a), Sexp::str(&**b)])
}

/// A field's values as `("a" "b")` pairs.
fn pairs(values: &[Sexp], name: &str) -> Res<Vec<(String, String)>> {
    values
        .iter()
        .map(|v| match v.as_list() {
            Some([a, b]) => Ok((as_string(a)?, as_string(b)?)),
            _ => Err(format!("field {name} must hold pairs of strings, not {v}")),
        })
        .collect()
}

fn error_field(error: &WireError) -> Sexp {
    field(
        "error",
        [Sexp::str(&*error.kind), Sexp::str(&*error.message)],
    )
}

// ---------------------------------------------------------------------------------------------
// Decoding helpers
// ---------------------------------------------------------------------------------------------

/// A message split into its tag and `(name value ...)` fields.
struct Fields<'a> {
    tag: &'a str,
    fields: Vec<(&'a str, &'a [Sexp])>,
}

type Res<T> = Result<T, String>;

impl<'a> Fields<'a> {
    fn split(datum: &'a Sexp) -> Result<Fields<'a>, DecodeError> {
        let items = datum.as_list().ok_or(DecodeError::NotAMessage)?;
        let (head, rest) = items.split_first().ok_or(DecodeError::NotAMessage)?;
        let tag = head.as_sym().ok_or(DecodeError::NotAMessage)?;
        let mut fields = Vec::with_capacity(rest.len());
        for item in rest {
            let malformed = || DecodeError::Malformed {
                tag: tag.to_owned(),
                id: None,
                reason: format!("field is not (name value ...): {item}"),
            };
            let parts = item.as_list().ok_or_else(malformed)?;
            let (name, values) = parts.split_first().ok_or_else(malformed)?;
            fields.push((name.as_sym().ok_or_else(malformed)?, values));
        }
        Ok(Fields { tag, fields })
    }

    fn get(&self, name: &str) -> Res<&'a [Sexp]> {
        self.fields
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, values)| *values)
            .ok_or_else(|| format!("missing field {name}"))
    }

    fn has(&self, name: &str) -> bool {
        self.fields.iter().any(|(n, _)| *n == name)
    }

    fn one(&self, name: &str) -> Res<&'a Sexp> {
        match self.get(name)? {
            [value] => Ok(value),
            other => Err(format!("field {name} expects 1 value, got {}", other.len())),
        }
    }

    fn uint(&self, name: &str) -> Res<u64> {
        as_uint(self.one(name)?).map_err(|e| format!("field {name}: {e}"))
    }

    fn int(&self, name: &str) -> Res<i64> {
        self.one(name)?
            .as_int()
            .ok_or_else(|| format!("field {name} must be an integer"))
    }

    fn string(&self, name: &str) -> Res<String> {
        as_string(self.one(name)?).map_err(|e| format!("field {name}: {e}"))
    }

    fn boolean(&self, name: &str) -> Res<bool> {
        self.one(name)?
            .as_bool()
            .ok_or_else(|| format!("field {name} must be a boolean"))
    }

    fn opt_int(&self, name: &str) -> Res<Option<i64>> {
        let value = self.one(name)?;
        if value.is_nil() {
            return Ok(None);
        }
        value
            .as_int()
            .map(Some)
            .ok_or_else(|| format!("field {name} must be an integer or ()"))
    }

    /// Decode `(ok ...)` / `(error kind message)`; `ok` gets the values after `ok`.
    fn result<T>(&self, ok: impl FnOnce(&'a [Sexp]) -> Res<T>) -> Res<Result<T, WireError>> {
        if self.has("ok") {
            return ok(self.get("ok")?).map(Ok);
        }
        match self
            .get("error")
            .map_err(|_| "missing field ok or error".to_owned())?
        {
            [kind, message] => Ok(Err(WireError::new(as_string(kind)?, as_string(message)?))),
            _ => Err("field error expects a kind and a message".to_owned()),
        }
    }
}

fn as_flag(sexp: &Sexp) -> Res<bool> {
    match sexp {
        Sexp::Bool(b) => Ok(*b),
        other if other.is_nil() => Ok(false),
        other => Err(format!("expected #t or #f, got {other}")),
    }
}

fn as_uint(sexp: &Sexp) -> Res<u64> {
    sexp.as_int()
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| format!("expected a non-negative integer, got {sexp}"))
}

fn as_string(sexp: &Sexp) -> Res<String> {
    sexp.as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("expected a string, got {sexp}"))
}

fn decode_with<T>(
    datum: &Sexp,
    body: impl FnOnce(&Fields<'_>) -> Result<Option<T>, String>,
) -> Result<T, DecodeError> {
    let fields = Fields::split(datum)?;
    match body(&fields) {
        Ok(Some(message)) => Ok(message),
        Ok(None) => Err(DecodeError::UnknownTag(fields.tag.to_owned())),
        Err(reason) => Err(DecodeError::Malformed {
            tag: fields.tag.to_owned(),
            id: fields.uint("id").ok(),
            reason,
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// Core -> Lisp
// ---------------------------------------------------------------------------------------------

impl CoreToLisp {
    pub fn to_sexp(&self) -> Sexp {
        match self {
            CoreToLisp::Welcome { protocol } => {
                message("welcome", [field("protocol", [Sexp::Int(*protocol)])])
            }
            CoreToLisp::Invoke(inv) => message(
                "invoke",
                [
                    field("id", [uint(inv.id)]),
                    field("command", [Sexp::str(&*inv.command)]),
                    field("args", [Sexp::list(inv.args.iter().map(Value::to_sexp))]),
                    field("buffer", [uint(inv.buffer)]),
                    field("point", [uint(inv.point)]),
                    field("point-max", [uint(inv.point_max)]),
                    field("rev", [uint(inv.rev)]),
                    field("focus", [uint(inv.focus)]),
                    field("prefix-arg", [opt_int(inv.prefix_arg)]),
                    field("deadline-ms", [uint(inv.deadline_ms)]),
                ]
                .into_iter()
                .chain(inv.request.map(|request| field("request", [uint(request)])))
                .chain(
                    (!inv.advice.is_empty())
                        .then(|| field("advice", inv.advice.iter().map(|h| uint(*h)))),
                )
                .chain(
                    (!inv.chain.is_empty())
                        .then(|| field("chain", inv.chain.iter().map(|p| Sexp::str(&**p)))),
                )
                .chain(inv.function.then(|| field("function", [Sexp::Bool(true)]))),
            ),
            CoreToLisp::Reply { id, result } => message(
                "reply",
                [
                    field("id", [uint(*id)]),
                    match result {
                        Ok(value) => field("ok", [value.to_sexp()]),
                        Err(error) => error_field(error),
                    },
                ],
            ),
            CoreToLisp::Event {
                event,
                handlers,
                args,
                run,
            } => message(
                "hook",
                [
                    field("event", [Sexp::str(&**event)]),
                    field("handlers", handlers.iter().map(|h| uint(*h))),
                    field("args", args.iter().map(Value::to_sexp)),
                ]
                .into_iter()
                .chain(HookRun::fields(run)),
            ),
            CoreToLisp::Hook {
                event,
                txn,
                handlers,
                run,
            } => message(
                "hook",
                [
                    field("event", [Sexp::str(&**event)]),
                    field(
                        "txn",
                        [
                            field(
                                "buffer",
                                [if txn.buffer == 0 {
                                    Sexp::nil()
                                } else {
                                    uint(txn.buffer)
                                }],
                            ),
                            field("rev", [uint(txn.rev)]),
                            field("source", [Sexp::str(txn.source.as_str())]),
                            field("kind", [Sexp::sym(txn.kind.as_str())]),
                            field("changes", [uint(txn.changes)]),
                            field("tree", txn.tree.iter().map(TreeEdit::to_sexp)),
                        ],
                    ),
                ]
                .into_iter()
                .chain(
                    handlers
                        .iter()
                        .map(|handlers| field("handlers", handlers.iter().map(|h| uint(*h)))),
                )
                .chain(HookRun::fields(run)),
            ),
            CoreToLisp::Cancel { id } => message("cancel", [field("id", [uint(*id)])]),
            CoreToLisp::ProcessOutput {
                process,
                stream,
                data,
            } => message(
                "process-output",
                [
                    field("process", [uint(*process)]),
                    field("stream", [Sexp::sym(stream.as_str())]),
                    field("data", [Sexp::str(&**data)]),
                ],
            ),
            CoreToLisp::ProcessExit { process, code } => message(
                "process-exit",
                [
                    field("process", [uint(*process)]),
                    field("code", [opt_int(*code)]),
                ],
            ),
            CoreToLisp::Grant {
                package,
                kind,
                target,
                always,
            } => message(
                "grant",
                [
                    field("package", [Sexp::str(&**package)]),
                    field("kind", [Sexp::sym(kind)]),
                    field("target", [Sexp::str(&**target)]),
                    field("always", [Sexp::Bool(*always)]),
                ],
            ),
            CoreToLisp::Setting { name, value } => message(
                "setting",
                [
                    field("name", [Sexp::str(&**name)]),
                    field("value", [value.to_sexp()]),
                ],
            ),
            CoreToLisp::AdviceState { inactive } => message(
                "advice-state",
                [field("inactive", inactive.iter().map(|h| uint(*h)))],
            ),
            CoreToLisp::LoadPackage {
                name,
                dir,
                main,
                files,
                grants,
            } => message(
                "load-package",
                [
                    field("name", [Sexp::str(&**name)]),
                    field("dir", [Sexp::str(&**dir)]),
                    field("main", [Sexp::str(&**main)]),
                    field("files", files.iter().map(pair)),
                    field("grants", grants.iter().map(pair)),
                ],
            ),
            CoreToLisp::RunConfig { name } => {
                message("run-config", [field("name", [Sexp::str(&**name)])])
            }
        }
    }

    pub fn from_sexp(datum: &Sexp) -> Result<CoreToLisp, DecodeError> {
        decode_with(datum, |f| {
            Ok(Some(match f.tag {
                "welcome" => CoreToLisp::Welcome {
                    protocol: f.int("protocol")?,
                },
                "invoke" => CoreToLisp::Invoke(Invoke {
                    id: f.uint("id")?,
                    command: f.string("command")?,
                    args: f
                        .one("args")?
                        .as_list()
                        .ok_or("field args must be a list")?
                        .iter()
                        .map(Value::from_sexp)
                        .collect::<Result<_, _>>()?,
                    buffer: f.uint("buffer")?,
                    point: f.uint("point")?,
                    point_max: f.uint("point-max")?,
                    rev: f.uint("rev")?,
                    focus: f.uint("focus")?,
                    prefix_arg: f.opt_int("prefix-arg")?,
                    deadline_ms: f.uint("deadline-ms")?,
                    request: if f.has("request") {
                        as_opt_uint(f.one("request")?)?
                    } else {
                        None
                    },
                    advice: if f.has("advice") {
                        f.get("advice")?
                            .iter()
                            .map(as_uint)
                            .collect::<Result<_, _>>()?
                    } else {
                        Vec::new()
                    },
                    chain: if f.has("chain") {
                        f.get("chain")?
                            .iter()
                            .map(as_string)
                            .collect::<Res<Vec<String>>>()?
                    } else {
                        Vec::new()
                    },
                    function: f.has("function") && f.boolean("function")?,
                }),
                "reply" => CoreToLisp::Reply {
                    id: f.uint("id")?,
                    result: f.result(|values| match values {
                        [value] => Value::from_sexp(value),
                        _ => Err("field ok expects 1 value".to_owned()),
                    })?,
                },
                "hook" if !f.has("txn") => CoreToLisp::Event {
                    event: f.string("event")?,
                    handlers: f
                        .get("handlers")?
                        .iter()
                        .map(as_uint)
                        .collect::<Result<_, _>>()?,
                    args: f
                        .get("args")?
                        .iter()
                        .map(Value::from_sexp)
                        .collect::<Result<_, _>>()?,
                    run: HookRun::decode(f)?,
                },
                "hook" => {
                    // The txn field's values are themselves fields; reuse the splitter.
                    let mut txn = vec![Sexp::sym("txn")];
                    txn.extend(f.get("txn")?.iter().cloned());
                    let txn = Sexp::List(txn);
                    let t = Fields::split(&txn).map_err(|e| e.to_string())?;
                    let source = t.string("source")?;
                    let kind = t
                        .one("kind")?
                        .as_sym()
                        .ok_or("field kind must be a symbol")?;
                    let buffer = t.one("buffer")?;
                    CoreToLisp::Hook {
                        event: f.string("event")?,
                        handlers: f
                            .has("handlers")
                            .then(|| f.get("handlers")?.iter().map(as_uint).collect())
                            .transpose()?,
                        run: HookRun::decode(f)?,
                        txn: TxnSummary {
                            buffer: if buffer.is_nil() { 0 } else { as_uint(buffer)? },
                            rev: t.uint("rev")?,
                            source: TxnSource::parse(&source)
                                .ok_or_else(|| format!("unknown txn source {source:?}"))?,
                            kind: ChangeKind::parse(kind)
                                .ok_or_else(|| format!("unknown txn kind {kind}"))?,
                            changes: t.uint("changes")?,
                            tree: t
                                .get("tree")?
                                .iter()
                                .map(TreeEdit::from_sexp)
                                .collect::<Result<_, _>>()?,
                        },
                    }
                }
                "cancel" => CoreToLisp::Cancel { id: f.uint("id")? },
                "process-output" => {
                    let stream = f.one("stream")?;
                    let name = stream.as_sym().ok_or("field stream must be a symbol")?;
                    CoreToLisp::ProcessOutput {
                        process: f.uint("process")?,
                        stream: ProcessStream::parse(name)
                            .ok_or_else(|| format!("unknown stream {name}"))?,
                        data: f.string("data")?,
                    }
                }
                "process-exit" => CoreToLisp::ProcessExit {
                    process: f.uint("process")?,
                    code: f.opt_int("code")?,
                },
                "grant" => CoreToLisp::Grant {
                    package: f.string("package")?,
                    kind: f
                        .one("kind")?
                        .as_sym()
                        .ok_or("field kind must be a symbol")?
                        .to_owned(),
                    target: f.string("target")?,
                    always: f.boolean("always")?,
                },
                "setting" => CoreToLisp::Setting {
                    name: f.string("name")?,
                    value: Value::from_sexp(f.one("value")?)?,
                },
                "advice-state" => CoreToLisp::AdviceState {
                    inactive: f
                        .get("inactive")?
                        .iter()
                        .map(as_uint)
                        .collect::<Result<_, _>>()?,
                },
                "load-package" => CoreToLisp::LoadPackage {
                    name: f.string("name")?,
                    dir: f.string("dir")?,
                    main: f.string("main")?,
                    files: pairs(f.get("files")?, "files")?,
                    grants: pairs(f.get("grants")?, "grants")?,
                },
                "run-config" => CoreToLisp::RunConfig {
                    name: f.string("name")?,
                },
                _ => return Ok(None),
            }))
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Lisp -> core
// ---------------------------------------------------------------------------------------------

impl TreeEdit {
    pub fn to_sexp(&self) -> Sexp {
        match self {
            TreeEdit::Inserted { node, parent } => field("inserted", [uint(*node), uint(*parent)]),
            TreeEdit::Removed { node, parent } => field("removed", [uint(*node), uint(*parent)]),
            TreeEdit::Moved { node, parent } => field("moved", [uint(*node), uint(*parent)]),
            TreeEdit::Attr { node, name } => field("attr", [uint(*node), Sexp::str(&**name)]),
        }
    }

    pub fn from_sexp(datum: &Sexp) -> Result<TreeEdit, String> {
        let items = datum.as_list().ok_or("tree change must be a list")?;
        let (head, args) = items.split_first().ok_or("empty tree change")?;
        match (
            head.as_sym()
                .ok_or("tree change must start with a symbol")?,
            args,
        ) {
            ("inserted", [node, parent]) => Ok(TreeEdit::Inserted {
                node: as_uint(node)?,
                parent: as_uint(parent)?,
            }),
            ("removed", [node, parent]) => Ok(TreeEdit::Removed {
                node: as_uint(node)?,
                parent: as_uint(parent)?,
            }),
            ("moved", [node, parent]) => Ok(TreeEdit::Moved {
                node: as_uint(node)?,
                parent: as_uint(parent)?,
            }),
            ("attr", [node, name]) => Ok(TreeEdit::Attr {
                node: as_uint(node)?,
                name: as_string(name)?,
            }),
            (name, _) => Err(format!("unknown or ill-formed tree change {name}")),
        }
    }
}

impl NodeSpec {
    /// `(element "name" (("attr" "value") ...) CHILD ...)` or `(text "content")`.
    pub fn to_sexp(&self) -> Sexp {
        match self {
            NodeSpec::Text(text) => field("text", [Sexp::str(&**text)]),
            NodeSpec::Element {
                name,
                attrs,
                children,
            } => {
                let attrs = Sexp::list(attrs.iter().map(|(name, value)| {
                    Sexp::List(vec![Sexp::str(&**name), Sexp::str(&**value)])
                }));
                let mut items = vec![Sexp::sym("element"), Sexp::str(&**name), attrs];
                items.extend(children.iter().map(NodeSpec::to_sexp));
                Sexp::List(items)
            }
        }
    }

    pub fn from_sexp(datum: &Sexp) -> Result<NodeSpec, String> {
        let items = datum.as_list().ok_or("node content must be a list")?;
        let (head, args) = items.split_first().ok_or("empty node content")?;
        match (
            head.as_sym()
                .ok_or("node content must start with a symbol")?,
            args,
        ) {
            ("text", [text]) => Ok(NodeSpec::Text(as_string(text)?)),
            ("element", [name, attrs, children @ ..]) => Ok(NodeSpec::Element {
                name: as_string(name)?,
                attrs: attrs
                    .as_list()
                    .ok_or("element attributes must be a list")?
                    .iter()
                    .map(|pair| match pair.as_list() {
                        Some([name, value]) => Ok((as_string(name)?, as_string(value)?)),
                        _ => Err("an attribute is (\"name\" \"value\")".to_owned()),
                    })
                    .collect::<Result<_, _>>()?,
                children: children
                    .iter()
                    .map(NodeSpec::from_sexp)
                    .collect::<Result<_, _>>()?,
            }),
            (name, _) => Err(format!("unknown or ill-formed node content {name}")),
        }
    }
}

impl NodeRef {
    fn to_sexp(self) -> Sexp {
        match self {
            NodeRef::Id(id) => uint(id),
            NodeRef::New(index) => field("new", [uint(index)]),
        }
    }

    fn from_sexp(datum: &Sexp) -> Result<NodeRef, String> {
        if let Some(n) = datum.as_int() {
            return u64::try_from(n)
                .map(NodeRef::Id)
                .map_err(|_| format!("expected a node id, got {datum}"));
        }
        match datum.as_list() {
            Some([head, index]) if head.as_sym() == Some("new") => {
                Ok(NodeRef::New(as_uint(index)?))
            }
            _ => Err(format!("expected a node id or (new N), got {datum}")),
        }
    }
}

fn opt_uint(n: Option<u64>) -> Sexp {
    n.map_or_else(Sexp::nil, uint)
}

fn as_strings(datum: &Sexp) -> Res<Vec<String>> {
    datum
        .as_list()
        .ok_or_else(|| format!("expected a list of strings, got {datum}"))?
        .iter()
        .map(as_string)
        .collect()
}

impl ElementMatch {
    /// `(role "name" ...)` or `(tag "name" ...)`.
    pub fn to_sexp(&self) -> Sexp {
        let (head, names) = match self {
            ElementMatch::Role(names) => ("role", names),
            ElementMatch::Tag(names) => ("tag", names),
        };
        field(head, names.iter().map(|name| Sexp::str(&**name)))
    }

    pub fn from_sexp(datum: &Sexp) -> Result<ElementMatch, String> {
        let items = datum.as_list().ok_or("a match must be a list")?;
        let (head, names) = items.split_first().ok_or("empty match")?;
        let names = names.iter().map(as_string).collect::<Result<Vec<_>, _>>()?;
        match head.as_sym().ok_or("a match must start with a symbol")? {
            "role" => Ok(ElementMatch::Role(names)),
            "tag" => Ok(ElementMatch::Tag(names)),
            other => Err(format!("unknown match {other}")),
        }
    }
}

fn as_opt_uint(datum: &Sexp) -> Res<Option<u64>> {
    if datum.is_nil() {
        Ok(None)
    } else {
        as_uint(datum).map(Some)
    }
}

impl LispToCore {
    pub fn to_sexp(&self) -> Sexp {
        match self {
            LispToCore::Hello { protocol, runtime } => message(
                "hello",
                [
                    field("protocol", [Sexp::Int(*protocol)]),
                    field("runtime", [Sexp::str(&**runtime)]),
                ],
            ),
            LispToCore::Ready => message("ready", []),
            LispToCore::Done { id, result } => message(
                "done",
                [
                    field("id", [uint(*id)]),
                    match result {
                        // Nil is written as an older runtime writes it.
                        Ok(value) if value.is_nil() => field("ok", []),
                        Ok(value) => field("ok", [value.to_sexp()]),
                        Err(error) => error_field(error),
                    },
                ],
            ),
            LispToCore::Ops {
                id,
                invoke,
                buffer,
                base,
                ops,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("buffer", [uint(*buffer)]),
                ];
                if let Some(base) = base {
                    fields.push(field("base", [uint(*base)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                fields.push(field("list", ops.iter().map(Op::to_sexp)));
                message("ops", fields)
            }
            LispToCore::Subscribe {
                id,
                event,
                handler,
                function,
                package,
                buffer,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("event", [Sexp::str(&**event)]),
                ];
                if let Some(handler) = handler {
                    fields.push(field("handler", [uint(*handler)]));
                }
                if let Some(function) = function {
                    fields.push(field("function", [Sexp::str(&**function)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if let Some(buffer) = buffer {
                    fields.push(field("buffer", [uint(*buffer)]));
                }
                message("subscribe", fields)
            }
            LispToCore::Unsubscribe { id, handler } => message(
                "unsubscribe",
                [field("id", [uint(*id)]), field("handler", [uint(*handler)])],
            ),
            LispToCore::Query {
                id,
                buffer,
                query,
                invoke,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("buffer", [uint(*buffer)]),
                    field("get", query.to_values()),
                ];
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("query", fields)
            }
            LispToCore::DefineCommand {
                id,
                name,
                effect,
                doc,
                source,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("effect", [Sexp::sym(effect.as_str())]),
                    field("doc", [Sexp::str(&**doc)]),
                    field(
                        "source",
                        [Sexp::str(&*source.file), Sexp::Int(i64::from(source.line))],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("define-command", fields)
            }
            LispToCore::AccessRefused {
                package,
                kind,
                target,
            } => message(
                "access-refused",
                [
                    field("package", [Sexp::str(&**package)]),
                    field("kind", [Sexp::sym(kind)]),
                    field("target", [Sexp::str(&**target)]),
                ],
            ),
            LispToCore::BindKey {
                id,
                layer,
                key,
                command,
                label,
                package,
                invoke,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("layer", [Sexp::str(&**layer)]),
                    field("key", [Sexp::str(&**key)]),
                    field("command", [Sexp::str(&**command)]),
                ];
                if let Some(label) = label {
                    fields.push(field("label", [Sexp::str(&**label)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                message("bind-key", fields)
            }
            LispToCore::DefinePackage {
                id,
                name,
                kind,
                version,
                description,
                depends,
                source,
            } => message(
                "define-package",
                [
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("kind", [Sexp::sym(kind)]),
                    field("version", [Sexp::str(&**version)]),
                    field("description", [Sexp::str(&**description)]),
                    field("depends", depends.iter().map(|d| Sexp::str(&**d))),
                    field("source", [Sexp::str(&**source)]),
                ],
            ),
            LispToCore::DefineSetting {
                id,
                name,
                kind,
                default,
                doc,
                local,
                source,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("type", [kind.clone()]),
                    field("default", [default.to_sexp()]),
                    field("doc", [Sexp::str(&**doc)]),
                    field("local", [Sexp::Bool(*local)]),
                    field(
                        "source",
                        [Sexp::str(&*source.file), Sexp::Int(i64::from(source.line))],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("define-setting", fields)
            }
            LispToCore::DefineMode {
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
            } => {
                let opt = |s: &Option<String>| match s {
                    Some(s) => Sexp::str(&**s),
                    None => Sexp::nil(),
                };
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("doc", [Sexp::str(&**doc)]),
                    field("global", [Sexp::Bool(*global)]),
                    field("lighter", [opt(lighter)]),
                    field("layer", [opt(layer)]),
                    field(
                        "source",
                        [Sexp::str(&*source.file), Sexp::Int(i64::from(source.line))],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if *body {
                    fields.push(field("body", [Sexp::Bool(true)]));
                }
                if *init_value {
                    fields.push(field("init-value", [Sexp::Bool(true)]));
                }
                message("define-mode", fields)
            }
            LispToCore::Advise {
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
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("kind", [Sexp::sym(kind.as_str())]),
                    field("how", [Sexp::sym(how)]),
                    field("handler", [uint(*handler)]),
                ];
                if let Some(function) = function {
                    fields.push(field("function", [Sexp::str(&**function)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if *depth != 0 {
                    fields.push(field("depth", [Sexp::Int(*depth)]));
                }
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(label) = label {
                    fields.push(field("label", [Sexp::str(&**label)]));
                }
                if let Some(source) = source {
                    fields.push(field("source", [Sexp::str(&**source)]));
                }
                message("advise", fields)
            }
            LispToCore::Unadvise { id, handler } => message(
                "unadvise",
                [field("id", [uint(*id)]), field("handler", [uint(*handler)])],
            ),
            LispToCore::DefineDerivedMode {
                id,
                name,
                parent,
                doc,
                mode_name,
                layer,
                source,
                package,
                body,
            } => {
                let opt = |s: &Option<String>| match s {
                    Some(s) => Sexp::str(&**s),
                    None => Sexp::nil(),
                };
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("parent", [opt(parent)]),
                    field("doc", [Sexp::str(&**doc)]),
                    field("mode-name", [Sexp::str(&**mode_name)]),
                    field("layer", [opt(layer)]),
                    field(
                        "source",
                        [Sexp::str(&*source.file), Sexp::Int(i64::from(source.line))],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if *body {
                    fields.push(field("body", [Sexp::Bool(true)]));
                }
                message("define-derived-mode", fields)
            }
            LispToCore::ReadFromMinibuffer {
                id,
                invoke,
                prompt,
                initial,
                candidates,
                require_match,
                history,
                category,
                kind,
                package,
                dir,
                default,
            } => {
                let candidates = candidates.iter().map(|(text, note)| match note {
                    Some(note) => Sexp::List(vec![Sexp::str(&**text), Sexp::str(&**note)]),
                    None => Sexp::str(&**text),
                });
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("prompt", [Sexp::str(&**prompt)]),
                    field("initial", [Sexp::str(&**initial)]),
                    field("candidates", [Sexp::List(candidates.collect())]),
                    field("require-match", [Sexp::Bool(*require_match)]),
                ];
                if let Some(history) = history {
                    fields.push(field("history", [Sexp::str(&**history)]));
                }
                if let Some(category) = category {
                    fields.push(field("category", [Sexp::str(&**category)]));
                }
                if let Some(kind) = kind {
                    fields.push(field("kind", [Sexp::sym(kind)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if let Some(dir) = dir {
                    fields.push(field("dir", [Sexp::str(&**dir)]));
                }
                if let Some(default) = default {
                    fields.push(field("default", [Sexp::str(&**default)]));
                }
                message("read-from-minibuffer", fields)
            }
            LispToCore::UnbindKey {
                id,
                layer,
                key,
                package,
                invoke,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("layer", [Sexp::str(&**layer)]),
                    field("key", [Sexp::str(&**key)]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                message("unbind-key", fields)
            }
            LispToCore::DefineFace {
                id,
                name,
                doc,
                inherit,
                foreground,
                background,
                italic,
                bold,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("doc", [Sexp::str(&**doc)]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if let Some(inherit) = inherit {
                    fields.push(field("inherit", [Sexp::str(&**inherit)]));
                }
                if !foreground.is_empty() {
                    fields.push(field(
                        "foreground",
                        foreground.iter().map(|c| Sexp::str(&**c)),
                    ));
                }
                if !background.is_empty() {
                    fields.push(field(
                        "background",
                        background.iter().map(|c| Sexp::str(&**c)),
                    ));
                }
                if let Some(italic) = italic {
                    fields.push(field("italic", [Sexp::Bool(*italic)]));
                }
                if let Some(bold) = bold {
                    fields.push(field("bold", [Sexp::Bool(*bold)]));
                }
                message("define-face", fields)
            }
            LispToCore::LabelKey {
                id,
                layer,
                key,
                label,
                package,
                invoke,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("layer", [Sexp::str(&**layer)]),
                    field("key", [Sexp::str(&**key)]),
                    field(
                        "label",
                        [match label {
                            Some(label) => Sexp::str(&**label),
                            None => Sexp::list([]),
                        }],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                message("label-key", fields)
            }
            LispToCore::Message { text, echo } => {
                let mut fields = vec![field("text", [Sexp::str(&**text)])];
                if !*echo {
                    fields.push(field("echo", [Sexp::Bool(false)]));
                }
                message("message", fields)
            }
            LispToCore::GcPause { us, major } => message(
                "gc-pause",
                [
                    field("us", [uint(*us)]),
                    field("major", [Sexp::Bool(*major)]),
                ],
            ),
            LispToCore::PackageLoaded { name, error } => message(
                "package-loaded",
                [
                    field("name", [Sexp::str(&**name)]),
                    match error {
                        None => field("ok", []),
                        Some(error) => error_field(error),
                    },
                ],
            ),
            LispToCore::RunCommand {
                id,
                invoke,
                buffer,
                command,
                args,
                prefix_arg,
                package,
                original,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("buffer", [opt_uint(*buffer)]),
                    field("command", [Sexp::str(&**command)]),
                    field("args", [Sexp::list(args.iter().map(Value::to_sexp))]),
                    field("prefix-arg", [opt_int(*prefix_arg)]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                if *original {
                    fields.push(field("original", [Sexp::Bool(true)]));
                }
                message("run-command", fields)
            }
            LispToCore::DefineFunction {
                id,
                name,
                doc,
                source,
                effect,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("effect", [Sexp::sym(effect.as_str())]),
                    field("doc", [Sexp::str(&**doc)]),
                    field(
                        "source",
                        [Sexp::str(&*source.file), Sexp::Int(i64::from(source.line))],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("define-function", fields)
            }
            LispToCore::Call {
                id,
                invoke,
                function,
                args,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("function", [Sexp::str(&**function)]),
                    field("args", [Sexp::list(args.iter().map(Value::to_sexp))]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("call", fields)
            }
            LispToCore::DefineHook {
                id,
                name,
                doc,
                args,
                owner_only,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("name", [Sexp::str(&**name)]),
                    field("doc", [Sexp::str(&**doc)]),
                    field("args", [Sexp::list(args.iter().map(|a| Sexp::str(&**a)))]),
                ];
                if *owner_only {
                    fields.push(field("owner-only", [Sexp::Bool(true)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("define-hook", fields)
            }
            LispToCore::RunHook {
                id,
                invoke,
                name,
                args,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("name", [Sexp::str(&**name)]),
                    field("args", [Sexp::list(args.iter().map(Value::to_sexp))]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("run-hook", fields)
            }
            LispToCore::ProvideService {
                id,
                service,
                function,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("service", [Sexp::str(&**service)]),
                    field("function", [Sexp::str(&**function)]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("provide-service", fields)
            }
            LispToCore::ServiceSet {
                id,
                invoke,
                service,
                buffer,
                value,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("service", [Sexp::str(&**service)]),
                    field("buffer", [opt_uint(*buffer)]),
                    field("value", [value.to_sexp()]),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("service-set", fields)
            }
            LispToCore::CreateBuffer {
                id,
                invoke,
                name,
                text,
                show,
                package,
            } => message(
                "create-buffer",
                [
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("name", [Sexp::str(&**name)]),
                    field("text", [Sexp::str(&**text)]),
                    field("show", [Sexp::Bool(*show)]),
                ]
                .into_iter()
                .chain(
                    package
                        .as_ref()
                        .map(|p| field("package", [Sexp::str(&**p)])),
                ),
            ),
            LispToCore::Chain { id, principals } => message(
                "chain",
                [
                    field("id", [uint(*id)]),
                    field("principals", principals.iter().map(|p| Sexp::str(&**p))),
                ],
            ),
            LispToCore::ProcessStart {
                id,
                invoke,
                program,
                args,
                dir,
                env,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("invoke", [opt_uint(*invoke)]),
                    field("program", [Sexp::str(&**program)]),
                    field("args", [Sexp::list(args.iter().map(|a| Sexp::str(&**a)))]),
                    field("dir", [dir.as_deref().map_or_else(Sexp::nil, Sexp::str)]),
                    field(
                        "env",
                        [Sexp::list(env.iter().map(|(name, value)| {
                            Sexp::list([Sexp::str(&**name), Sexp::str(&**value)])
                        }))],
                    ),
                ];
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("process-start", fields)
            }
            LispToCore::ProcessSend {
                id,
                process,
                data,
                invoke,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("process", [uint(*process)]),
                    field("data", [Sexp::str(&**data)]),
                ];
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("process-send", fields)
            }
            LispToCore::ProcessClose {
                id,
                process,
                invoke,
                package,
            } => {
                let mut fields = vec![field("id", [uint(*id)]), field("process", [uint(*process)])];
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("process-close", fields)
            }
            LispToCore::ProcessKill {
                id,
                process,
                invoke,
                package,
            } => {
                let mut fields = vec![field("id", [uint(*id)]), field("process", [uint(*process)])];
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("process-kill", fields)
            }
            LispToCore::File {
                id,
                op,
                path,
                data,
                invoke,
                package,
            } => {
                let mut fields = vec![
                    field("id", [uint(*id)]),
                    field("op", [Sexp::str(&**op)]),
                    field("path", [Sexp::str(&**path)]),
                ];
                if let Some(data) = data {
                    fields.push(field("data", [Sexp::str(&**data)]));
                }
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("file", fields)
            }
            LispToCore::Net {
                id,
                url,
                invoke,
                package,
            } => {
                let mut fields = vec![field("id", [uint(*id)]), field("url", [Sexp::str(&**url)])];
                if let Some(invoke) = invoke {
                    fields.push(field("invoke", [uint(*invoke)]));
                }
                if let Some(package) = package {
                    fields.push(field("package", [Sexp::str(&**package)]));
                }
                message("net", fields)
            }
        }
    }

    pub fn from_sexp(datum: &Sexp) -> Result<LispToCore, DecodeError> {
        decode_with(datum, |f| {
            Ok(Some(match f.tag {
                "hello" => LispToCore::Hello {
                    protocol: f.int("protocol")?,
                    runtime: f.string("runtime")?,
                },
                "ready" => LispToCore::Ready,
                "done" => LispToCore::Done {
                    id: f.uint("id")?,
                    result: f.result(|values| match values {
                        [] => Ok(Value::nil()),
                        [value] => Value::from_sexp(value),
                        _ => Err("field ok holds at most one value".to_owned()),
                    })?,
                },
                "ops" => LispToCore::Ops {
                    id: f.uint("id")?,
                    invoke: {
                        let value = f.one("invoke")?;
                        if value.is_nil() {
                            None
                        } else {
                            Some(as_uint(value)?)
                        }
                    },
                    buffer: f.uint("buffer")?,
                    base: if f.has("base") {
                        Some(f.uint("base")?)
                    } else {
                        None
                    },
                    ops: f
                        .get("list")?
                        .iter()
                        .map(Op::from_sexp)
                        .collect::<Result<_, _>>()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "subscribe" => LispToCore::Subscribe {
                    id: f.uint("id")?,
                    event: f.string("event")?,
                    handler: f.has("handler").then(|| f.uint("handler")).transpose()?,
                    function: f
                        .has("function")
                        .then(|| f.string("function"))
                        .transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                    buffer: f.has("buffer").then(|| f.uint("buffer")).transpose()?,
                },
                "unsubscribe" => LispToCore::Unsubscribe {
                    id: f.uint("id")?,
                    handler: f.uint("handler")?,
                },
                "query" => LispToCore::Query {
                    id: f.uint("id")?,
                    buffer: f.uint("buffer")?,
                    query: Query::from_values(f.get("get")?)?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "define-command" => {
                    let effect = f
                        .one("effect")?
                        .as_sym()
                        .ok_or("field effect must be a symbol")?;
                    let source = match f.get("source")? {
                        [file, line] => SourceLoc {
                            file: as_string(file)?,
                            line: u32::try_from(as_uint(line)?)
                                .map_err(|_| "source line out of range")?,
                        },
                        _ => return Err("field source expects a file and a line".to_owned()),
                    };
                    LispToCore::DefineCommand {
                        id: f.uint("id")?,
                        name: f.string("name")?,
                        effect: Effect::parse(effect)
                            .ok_or_else(|| format!("unknown effect class {effect}"))?,
                        doc: f.string("doc")?,
                        source,
                        package: f.has("package").then(|| f.string("package")).transpose()?,
                    }
                }
                "access-refused" => LispToCore::AccessRefused {
                    package: f.string("package")?,
                    kind: f
                        .one("kind")?
                        .as_sym()
                        .ok_or("field kind must be a symbol")?
                        .to_owned(),
                    target: f.string("target")?,
                },
                "bind-key" => LispToCore::BindKey {
                    id: f.uint("id")?,
                    layer: f.string("layer")?,
                    key: f.string("key")?,
                    command: f.string("command")?,
                    label: f.has("label").then(|| f.string("label")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                },
                "define-face" => LispToCore::DefineFace {
                    id: f.uint("id")?,
                    name: f.string("name")?,
                    doc: f.string("doc")?,
                    inherit: f.has("inherit").then(|| f.string("inherit")).transpose()?,
                    foreground: match f.has("foreground") {
                        true => f
                            .get("foreground")?
                            .iter()
                            .map(as_string)
                            .collect::<Res<_>>()?,
                        false => Vec::new(),
                    },
                    background: match f.has("background") {
                        true => f
                            .get("background")?
                            .iter()
                            .map(as_string)
                            .collect::<Res<_>>()?,
                        false => Vec::new(),
                    },
                    italic: f.has("italic").then(|| f.boolean("italic")).transpose()?,
                    bold: f.has("bold").then(|| f.boolean("bold")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "label-key" => LispToCore::LabelKey {
                    id: f.uint("id")?,
                    layer: f.string("layer")?,
                    key: f.string("key")?,
                    label: match f.one("label")? {
                        label if label.is_nil() => None,
                        label => Some(as_string(label)?),
                    },
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                },
                "define-package" => LispToCore::DefinePackage {
                    id: f.uint("id")?,
                    name: f.string("name")?,
                    kind: f
                        .one("kind")?
                        .as_sym()
                        .ok_or("field kind must be a symbol")?
                        .to_owned(),
                    version: f.string("version")?,
                    description: f.string("description")?,
                    depends: match f.has("depends") {
                        true => f
                            .get("depends")?
                            .iter()
                            .map(as_string)
                            .collect::<Res<Vec<String>>>()
                            .map_err(|e| format!("field depends: {e}"))?,
                        false => Vec::new(),
                    },
                    source: f.string("source")?,
                },
                "define-setting" => LispToCore::DefineSetting {
                    id: f.uint("id")?,
                    name: f.string("name")?,
                    kind: f.one("type")?.clone(),
                    default: Value::from_sexp(f.one("default")?)?,
                    doc: f.string("doc")?,
                    local: f.boolean("local")?,
                    source: match f.get("source")? {
                        [file, line] => SourceLoc {
                            file: as_string(file)?,
                            line: u32::try_from(as_uint(line)?)
                                .map_err(|_| "source line out of range")?,
                        },
                        _ => return Err("field source expects a file and a line".to_owned()),
                    },
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "define-mode" => {
                    let opt = |name: &str| -> Res<Option<String>> {
                        let value = f.one(name)?;
                        match value.is_nil() {
                            true => Ok(None),
                            false => as_string(value).map(Some),
                        }
                    };
                    LispToCore::DefineMode {
                        id: f.uint("id")?,
                        name: f.string("name")?,
                        doc: f.string("doc")?,
                        global: f.boolean("global")?,
                        lighter: opt("lighter")?,
                        layer: opt("layer")?,
                        source: match f.get("source")? {
                            [file, line] => SourceLoc {
                                file: as_string(file)?,
                                line: u32::try_from(as_uint(line)?)
                                    .map_err(|_| "source line out of range")?,
                            },
                            _ => return Err("field source expects a file and a line".to_owned()),
                        },
                        package: f.has("package").then(|| f.string("package")).transpose()?,
                        body: f.has("body") && f.boolean("body")?,
                        init_value: f.has("init-value") && f.boolean("init-value")?,
                    }
                }
                "advise" => {
                    let kind = f
                        .one("kind")?
                        .as_sym()
                        .ok_or("field kind must be a symbol")?;
                    let how = f.one("how")?.as_sym().ok_or("field how must be a symbol")?;
                    LispToCore::Advise {
                        id: f.uint("id")?,
                        name: f.string("name")?,
                        kind: AdviceKind::parse(kind)
                            .ok_or_else(|| format!("unknown advice kind {kind}"))?,
                        how: how.to_owned(),
                        handler: f.uint("handler")?,
                        function: f
                            .has("function")
                            .then(|| f.string("function"))
                            .transpose()?,
                        package: f.has("package").then(|| f.string("package")).transpose()?,
                        depth: if f.has("depth") { f.int("depth")? } else { 0 },
                        invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                        label: f.has("label").then(|| f.string("label")).transpose()?,
                        source: f.has("source").then(|| f.string("source")).transpose()?,
                    }
                }
                "unadvise" => LispToCore::Unadvise {
                    id: f.uint("id")?,
                    handler: f.uint("handler")?,
                },
                "define-derived-mode" => {
                    let opt = |name: &str| -> Res<Option<String>> {
                        let value = f.one(name)?;
                        match value.is_nil() {
                            true => Ok(None),
                            false => as_string(value).map(Some),
                        }
                    };
                    LispToCore::DefineDerivedMode {
                        id: f.uint("id")?,
                        name: f.string("name")?,
                        parent: opt("parent")?,
                        doc: f.string("doc")?,
                        mode_name: f.string("mode-name")?,
                        layer: opt("layer")?,
                        source: match f.get("source")? {
                            [file, line] => SourceLoc {
                                file: as_string(file)?,
                                line: u32::try_from(as_uint(line)?)
                                    .map_err(|_| "source line out of range")?,
                            },
                            _ => return Err("field source expects a file and a line".to_owned()),
                        },
                        package: f.has("package").then(|| f.string("package")).transpose()?,
                        body: f.has("body") && f.boolean("body")?,
                    }
                }
                "read-from-minibuffer" => {
                    let candidates = match f.one("candidates")? {
                        list if list.is_nil() => Vec::new(),
                        list => list
                            .as_list()
                            .ok_or("field candidates must be a list")?
                            .iter()
                            .map(|c| match c.as_list() {
                                Some([text, note]) => {
                                    Ok((as_string(text)?, Some(as_string(note)?)))
                                }
                                _ => Ok((as_string(c)?, None)),
                            })
                            .collect::<Res<Vec<_>>>()?,
                    };
                    let opt = |name: &str| f.has(name).then(|| f.string(name)).transpose();
                    LispToCore::ReadFromMinibuffer {
                        id: f.uint("id")?,
                        invoke: as_opt_uint(f.one("invoke")?)?,
                        package: opt("package")?,
                        dir: opt("dir")?,
                        default: opt("default")?,
                        prompt: f.string("prompt")?,
                        initial: if f.has("initial") {
                            f.string("initial")?
                        } else {
                            String::new()
                        },
                        candidates,
                        require_match: f.has("require-match") && f.boolean("require-match")?,
                        history: opt("history")?,
                        category: opt("category")?,
                        kind: match f.has("kind") {
                            true => Some(
                                f.one("kind")?
                                    .as_sym()
                                    .ok_or("field kind must be a symbol")?
                                    .to_owned(),
                            ),
                            false => None,
                        },
                    }
                }
                "unbind-key" => LispToCore::UnbindKey {
                    id: f.uint("id")?,
                    layer: f.string("layer")?,
                    key: f.string("key")?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                },
                "message" => LispToCore::Message {
                    text: f.string("text")?,
                    echo: !f.has("echo") || f.boolean("echo")?,
                },
                "gc-pause" => LispToCore::GcPause {
                    us: f.uint("us")?,
                    major: f.boolean("major")?,
                },
                "package-loaded" => LispToCore::PackageLoaded {
                    name: f.string("name")?,
                    error: f.result(|_| Ok(()))?.err(),
                },
                "run-command" => LispToCore::RunCommand {
                    id: f.uint("id")?,
                    invoke: as_opt_uint(f.one("invoke")?)?,
                    buffer: if f.has("buffer") {
                        as_opt_uint(f.one("buffer")?)?
                    } else {
                        None
                    },
                    command: f.string("command")?,
                    args: if f.has("args") {
                        f.one("args")?
                            .as_list()
                            .ok_or("field args must be a list")?
                            .iter()
                            .map(Value::from_sexp)
                            .collect::<Result<_, _>>()?
                    } else {
                        Vec::new()
                    },
                    prefix_arg: if f.has("prefix-arg") {
                        f.opt_int("prefix-arg")?
                    } else {
                        None
                    },
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                    original: f.has("original") && f.boolean("original")?,
                },
                "chain" => LispToCore::Chain {
                    id: f.uint("id")?,
                    principals: match f.has("principals") {
                        true => f
                            .get("principals")?
                            .iter()
                            .map(as_string)
                            .collect::<Res<Vec<String>>>()
                            .map_err(|e| format!("field principals: {e}"))?,
                        false => Vec::new(),
                    },
                },
                "define-function" => {
                    let effect = f
                        .one("effect")?
                        .as_sym()
                        .ok_or("field effect must be a symbol")?;
                    let source = match f.get("source")? {
                        [file, line] => SourceLoc {
                            file: as_string(file)?,
                            line: u32::try_from(as_uint(line)?)
                                .map_err(|_| "source line out of range")?,
                        },
                        _ => return Err("field source expects a file and a line".to_owned()),
                    };
                    LispToCore::DefineFunction {
                        id: f.uint("id")?,
                        name: f.string("name")?,
                        effect: Effect::parse(effect)
                            .ok_or_else(|| format!("unknown effect class {effect}"))?,
                        doc: f.string("doc")?,
                        source,
                        package: f.has("package").then(|| f.string("package")).transpose()?,
                    }
                }
                "define-hook" => LispToCore::DefineHook {
                    id: f.uint("id")?,
                    name: f.string("name")?,
                    doc: f.string("doc")?,
                    args: f
                        .one("args")?
                        .as_list()
                        .ok_or("field args must be a list")?
                        .iter()
                        .map(as_string)
                        .collect::<Res<Vec<String>>>()
                        .map_err(|e| format!("field args: {e}"))?,
                    owner_only: f.has("owner-only") && f.boolean("owner-only")?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "run-hook" => LispToCore::RunHook {
                    id: f.uint("id")?,
                    invoke: as_opt_uint(f.one("invoke")?)?,
                    name: f.string("name")?,
                    args: f
                        .one("args")?
                        .as_list()
                        .ok_or("field args must be a list")?
                        .iter()
                        .map(Value::from_sexp)
                        .collect::<Result<_, _>>()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "provide-service" => LispToCore::ProvideService {
                    id: f.uint("id")?,
                    service: f.string("service")?,
                    function: f.string("function")?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "service-set" => LispToCore::ServiceSet {
                    id: f.uint("id")?,
                    invoke: as_opt_uint(f.one("invoke")?)?,
                    service: f.string("service")?,
                    buffer: as_opt_uint(f.one("buffer")?)?,
                    value: Value::from_sexp(f.one("value")?)?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "call" => LispToCore::Call {
                    id: f.uint("id")?,
                    invoke: as_opt_uint(f.one("invoke")?)?,
                    function: f.string("function")?,
                    args: if f.has("args") {
                        f.one("args")?
                            .as_list()
                            .ok_or("field args must be a list")?
                            .iter()
                            .map(Value::from_sexp)
                            .collect::<Result<_, _>>()?
                    } else {
                        Vec::new()
                    },
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "create-buffer" => LispToCore::CreateBuffer {
                    id: f.uint("id")?,
                    invoke: if f.has("invoke") {
                        as_opt_uint(f.one("invoke")?)?
                    } else {
                        None
                    },
                    name: f.string("name")?,
                    text: if f.has("text") {
                        f.string("text")?
                    } else {
                        String::new()
                    },
                    show: f.has("show") && f.boolean("show")?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "process-start" => LispToCore::ProcessStart {
                    id: f.uint("id")?,
                    invoke: if f.has("invoke") {
                        as_opt_uint(f.one("invoke")?)?
                    } else {
                        None
                    },
                    program: f.string("program")?,
                    args: if f.has("args") {
                        f.one("args")?
                            .as_list()
                            .ok_or("field args must be a list of strings")?
                            .iter()
                            .map(as_string)
                            .collect::<Result<_, _>>()?
                    } else {
                        Vec::new()
                    },
                    dir: match f.has("dir").then(|| f.one("dir")).transpose()? {
                        None => None,
                        Some(dir) if dir.is_nil() => None,
                        Some(dir) => Some(as_string(dir)?),
                    },
                    env: if f.has("env") {
                        f.one("env")?
                            .as_list()
                            .ok_or("field env must be a list")?
                            .iter()
                            .map(|pair| match pair.as_list() {
                                Some([name, value]) => Ok((as_string(name)?, as_string(value)?)),
                                _ => Err(format!("env entry is not (\"name\" \"value\"): {pair}")),
                            })
                            .collect::<Result<_, _>>()?
                    } else {
                        Vec::new()
                    },
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "process-send" => LispToCore::ProcessSend {
                    id: f.uint("id")?,
                    process: f.uint("process")?,
                    data: f.string("data")?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "process-close" => LispToCore::ProcessClose {
                    id: f.uint("id")?,
                    process: f.uint("process")?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "process-kill" => LispToCore::ProcessKill {
                    id: f.uint("id")?,
                    process: f.uint("process")?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "file" => LispToCore::File {
                    id: f.uint("id")?,
                    op: f.string("op")?,
                    path: f.string("path")?,
                    data: f.has("data").then(|| f.string("data")).transpose()?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                "net" => LispToCore::Net {
                    id: f.uint("id")?,
                    url: f.string("url")?,
                    invoke: f.has("invoke").then(|| f.uint("invoke")).transpose()?,
                    package: f.has("package").then(|| f.string("package")).transpose()?,
                },
                _ => return Ok(None),
            }))
        })
    }
}

#[cfg(test)]
mod golden;
#[cfg(test)]
mod properties;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn core_samples() -> Vec<CoreToLisp> {
        vec![
            CoreToLisp::Welcome {
                protocol: PROTOCOL_VERSION,
            },
            CoreToLisp::Invoke(Invoke {
                id: 7,
                command: "upcase-word".into(),
                args: vec![],
                buffer: 1,
                point: 12,
                point_max: 40,
                rev: 5,
                focus: 1,
                prefix_arg: None,
                deadline_ms: 4,
                request: None,
                advice: Vec::new(),
                chain: Vec::new(),
                function: false,
            }),
            CoreToLisp::Invoke(Invoke {
                id: 8,
                command: "weird \"name\"\n".into(),
                args: vec![
                    Value::Int(-3),
                    Value::Str("λ".into()),
                    Value::List(vec![Value::Bool(true)]),
                ],
                buffer: 2,
                point: 0,
                point_max: 9,
                rev: 3,
                focus: 14,
                prefix_arg: Some(-4),
                deadline_ms: 0,
                request: Some(50),
                advice: Vec::new(),
                chain: Vec::new(),
                function: false,
            }),
            CoreToLisp::Cancel { id: 8 },
            CoreToLisp::ProcessOutput {
                process: 3,
                stream: ProcessStream::Stderr,
                data: "line\n\"λ\"".into(),
            },
            CoreToLisp::ProcessExit {
                process: 3,
                code: Some(-1),
            },
            CoreToLisp::ProcessExit {
                process: 4,
                code: None,
            },
            CoreToLisp::Setting {
                name: "toy-width".into(),
                value: Value::Int(72),
            },
            CoreToLisp::LoadPackage {
                name: "foo".into(),
                dir: "/data/packages/foo/0123abcd".into(),
                main: "foo.rkt".into(),
                files: vec![
                    ("foo.rkt".into(), "ab".repeat(32)),
                    ("lib/x.rkt".into(), "cd".repeat(32)),
                ],
                grants: vec![("net".into(), "api.example.com".into())],
            },
            CoreToLisp::LoadPackage {
                name: "bar".into(),
                dir: "/d".into(),
                main: "bar.el".into(),
                files: Vec::new(),
                grants: Vec::new(),
            },
            CoreToLisp::RunConfig { name: "foo".into() },
            CoreToLisp::Setting {
                name: "s/s-separator".into(),
                value: Value::List(vec![Value::Str("a".into()), Value::Bool(false)]),
            },
            CoreToLisp::Grant {
                package: "pkg/fetch.rkt".into(),
                kind: "file".into(),
                target: "/Users/me/notes".into(),
                always: true,
            },
            CoreToLisp::Hook {
                event: "after-change".into(),
                txn: TxnSummary {
                    buffer: 0,
                    rev: 0,
                    source: TxnSource::Lisp,
                    kind: ChangeKind::Undo,
                    changes: 0,
                    tree: vec![
                        TreeEdit::Inserted { node: 9, parent: 4 },
                        TreeEdit::Removed { node: 9, parent: 4 },
                        TreeEdit::Moved { node: 9, parent: 5 },
                        TreeEdit::Attr {
                            node: 9,
                            name: "class".into(),
                        },
                    ],
                },
                handlers: Some(vec![3, 5]),
                run: Some(HookRun {
                    invoke: 40,
                    buffer: 1,
                }),
            },
            CoreToLisp::Event {
                event: "after-save-hook".into(),
                handlers: vec![2],
                args: vec![Value::Int(12), Value::Str("/tmp/a b".into())],
                run: None,
            },
            CoreToLisp::Event {
                event: "prog-mode-hook".into(),
                handlers: vec![4, 6],
                args: vec![Value::Int(3)],
                run: Some(HookRun {
                    invoke: 41,
                    buffer: 3,
                }),
            },
            CoreToLisp::Reply {
                id: 31,
                result: Ok(Value::Str("hello".into())),
            },
            CoreToLisp::Reply {
                id: 32,
                result: Ok(Value::nil()),
            },
            CoreToLisp::Reply {
                id: 33,
                result: Err(WireError::new(
                    error_kind::OUT_OF_RANGE,
                    "delete 5..9 but point-max is 7",
                )),
            },
            // The one variant no sample had until properties.rs counted them.
            CoreToLisp::AdviceState {
                inactive: vec![3, 9],
            },
            CoreToLisp::AdviceState {
                inactive: Vec::new(),
            },
            // Last: documented_examples_decode takes it.
            CoreToLisp::Hook {
                event: "after-change".into(),
                txn: TxnSummary {
                    buffer: 1,
                    rev: 42,
                    source: TxnSource::User,
                    kind: ChangeKind::Edit,
                    changes: 1,
                    tree: Vec::new(),
                },
                handlers: None,
                run: None,
            },
        ]
    }

    pub(super) fn lisp_samples() -> Vec<LispToCore> {
        vec![
            // Four variants no sample had until properties.rs counted them.
            LispToCore::Advise {
                id: 3,
                name: "forward-char".into(),
                kind: AdviceKind::Command,
                how: "around".into(),
                handler: 7,
                function: Some("twice".into()),
                package: Some("init.rkt".into()),
                depth: -50,
                invoke: None,
                label: None,
                source: None,
            },
            LispToCore::Advise {
                id: 4,
                name: "helper \"q\"".into(),
                kind: AdviceKind::Function,
                how: "before".into(),
                handler: 8,
                function: None,
                package: None,
                depth: 0,
                invoke: None,
                label: None,
                source: None,
            },
            LispToCore::Unadvise { id: 5, handler: 7 },
            LispToCore::DefineDerivedMode {
                id: 6,
                name: "notes-mode".into(),
                parent: Some("text-mode".into()),
                doc: "Notes.\nTwo lines.".into(),
                mode_name: "Notes".into(),
                layer: Some("notes-mode-map".into()),
                source: SourceLoc {
                    file: "/home/me/init.rkt".into(),
                    line: 12,
                },
                package: Some("init.rkt".into()),
                body: true,
            },
            LispToCore::DefineDerivedMode {
                id: 7,
                name: "a-mode".into(),
                parent: None,
                doc: String::new(),
                mode_name: String::new(),
                layer: None,
                source: SourceLoc {
                    file: "f".into(),
                    line: 1,
                },
                package: None,
                body: false,
            },
            LispToCore::ReadFromMinibuffer {
                id: 8,
                invoke: Some(9),
                package: Some("init.rkt".into()),
                prompt: "Q: ".into(),
                initial: "λ".into(),
                candidates: vec![("a".into(), None), ("b".into(), Some("n".into()))],
                require_match: true,
                history: Some("my-history".into()),
                category: Some("file".into()),
                kind: Some("y-or-n".into()),
                dir: Some("/tmp".into()),
                default: Some("/tmp/x".into()),
            },
            LispToCore::ReadFromMinibuffer {
                id: 10,
                invoke: None,
                package: None,
                prompt: String::new(),
                initial: String::new(),
                candidates: Vec::new(),
                require_match: false,
                history: None,
                category: None,
                kind: None,
                dir: None,
                default: None,
            },
            LispToCore::ProcessStart {
                id: 60,
                invoke: Some(7),
                program: "cat".into(),
                args: vec!["-u".into(), "a b".into()],
                dir: Some("/tmp".into()),
                env: vec![("K".into(), "v".into())],
                package: Some("lisp/init/main.rkt".into()),
            },
            LispToCore::ProcessStart {
                id: 61,
                invoke: None,
                program: "lake".into(),
                args: vec![],
                dir: None,
                env: vec![],
                package: None,
            },
            LispToCore::ProcessSend {
                id: 62,
                process: 3,
                data: "x\ny".into(),
                invoke: None,
                package: None,
            },
            LispToCore::ProcessClose {
                id: 63,
                process: 3,
                invoke: None,
                package: None,
            },
            LispToCore::ProcessKill {
                id: 64,
                process: 3,
                invoke: None,
                package: None,
            },
            LispToCore::Hello {
                protocol: 2,
                runtime: "racket-cs 9.3".into(),
            },
            LispToCore::Ready,
            LispToCore::Subscribe {
                id: 40,
                event: "after-change".into(),
                handler: None,
                function: None,
                package: None,
                buffer: None,
            },
            LispToCore::Ops {
                package: None,
                id: 41,
                invoke: None,
                buffer: 1,
                base: Some(17),
                ops: vec![
                    Op::InsertNode {
                        parent: NodeRef::Id(4),
                        index: Some(0),
                        content: NodeSpec::Element {
                            name: "p".into(),
                            attrs: vec![("class".into(), "note".into())],
                            children: vec![
                                NodeSpec::Text("see ".into()),
                                NodeSpec::Element {
                                    name: "b".into(),
                                    attrs: Vec::new(),
                                    children: vec![NodeSpec::Text("this".into())],
                                },
                            ],
                        },
                    },
                    Op::InsertNode {
                        parent: NodeRef::New(0),
                        index: None,
                        content: NodeSpec::Text("!".into()),
                    },
                    Op::SetAttr {
                        node: NodeRef::New(0),
                        name: "id".into(),
                        value: Some("n".into()),
                    },
                    Op::SetAttr {
                        node: NodeRef::Id(9),
                        name: "hidden".into(),
                        value: None,
                    },
                    Op::MoveNode {
                        node: NodeRef::Id(9),
                        parent: NodeRef::New(0),
                        index: None,
                    },
                    Op::MoveNode {
                        node: NodeRef::Id(9),
                        parent: NodeRef::Id(4),
                        index: Some(2),
                    },
                    Op::RemoveNode {
                        node: NodeRef::Id(9),
                    },
                    Op::SetPosition {
                        node: NodeRef::Id(12),
                        offset: 3,
                    },
                ],
            },
            LispToCore::Done {
                id: 7,
                result: Ok(Value::nil()),
            },
            LispToCore::Done {
                id: 7,
                result: Err(WireError::new("elisp-error", "boom")),
            },
            LispToCore::Ops {
                package: None,
                id: 32,
                invoke: Some(7),
                buffer: 1,
                base: None,
                ops: vec![
                    Op::Delete { start: 8, end: 12 },
                    Op::Insert {
                        pos: 8,
                        text: "WORD".into(),
                    },
                    Op::SetPoint { pos: 12 },
                    Op::SetProp {
                        start: 8,
                        end: 12,
                        name: "face".into(),
                        value: Value::Str("bold".into()),
                    },
                    Op::SetProp {
                        start: 8,
                        end: 12,
                        name: "face".into(),
                        value: Value::nil(),
                    },
                ],
            },
            LispToCore::Ops {
                package: None,
                id: 33,
                invoke: None,
                buffer: 1,
                base: None,
                ops: vec![],
            },
            LispToCore::Query {
                package: None,
                id: 34,
                buffer: 1,
                query: Query::BufferSubstring { start: 0, end: 5 },
                invoke: None,
            },
            LispToCore::Query {
                package: None,
                id: 35,
                buffer: 1,
                query: Query::Point,
                invoke: None,
            },
            LispToCore::Query {
                package: None,
                id: 36,
                buffer: 1,
                query: Query::PointMax,
                invoke: None,
            },
            LispToCore::Query {
                package: None,
                id: 37,
                buffer: 1,
                query: Query::CharAfter { pos: 3 },
                invoke: None,
            },
            LispToCore::DefineCommand {
                id: 1,
                name: "upcase-word".into(),
                effect: Effect::Reversible,
                doc: "Convert the word at point to upper case.".into(),
                source: SourceLoc {
                    file: "lisp/examples/commands.rkt".into(),
                    line: 12,
                },
                package: None,
            },
            LispToCore::DefineCommand {
                id: 3,
                name: "fetch".into(),
                effect: Effect::External,
                doc: String::new(),
                source: SourceLoc {
                    file: "lisp/examples/commands.rkt".into(),
                    line: 1,
                },
                package: Some("pkg/fetch.rkt".into()),
            },
            LispToCore::AccessRefused {
                package: "pkg/fetch.rkt".into(),
                kind: "net".into(),
                target: "example.com".into(),
            },
            LispToCore::BindKey {
                id: 2,
                layer: "global".into(),
                key: "C-c u".into(),
                command: "upcase-word".into(),
                label: None,
                package: None,
                invoke: None,
            },
            LispToCore::BindKey {
                id: 3,
                layer: "evil-leader".into(),
                key: "SPC b y".into(),
                command: "copy-whole-buffer-to-clipboard".into(),
                label: Some("Copy buffer".into()),
                package: Some("/Users/me/pkg/toy.rkt".into()),
                invoke: None,
            },
            LispToCore::UnbindKey {
                id: 4,
                layer: "evil-leader".into(),
                key: "SPC b y".into(),
                package: None,
                invoke: None,
            },
            LispToCore::Subscribe {
                id: 9,
                event: "after-save-hook".into(),
                handler: Some(3),
                function: Some("note-saved".into()),
                package: Some("pkg/toy.rkt".into()),
                buffer: None,
            },
            LispToCore::Unsubscribe { id: 10, handler: 3 },
            LispToCore::DefineMode {
                id: 11,
                name: "toy-mode".into(),
                doc: "Shout.".into(),
                global: false,
                lighter: Some(" Toy".into()),
                layer: None,
                source: SourceLoc {
                    file: "pkg/toy.rkt".into(),
                    line: 9,
                },
                package: Some("pkg/toy.rkt".into()),
                body: false,
                init_value: false,
            },
            LispToCore::DefineMode {
                id: 12,
                name: "shout-mode".into(),
                doc: "Shout.".into(),
                global: true,
                lighter: None,
                layer: Some("shout-mode-map".into()),
                source: SourceLoc {
                    file: "pkg/toy.rkt".into(),
                    line: 10,
                },
                package: None,
                body: true,
                init_value: true,
            },
            LispToCore::DefinePackage {
                id: 5,
                name: "string-inflection".into(),
                kind: "elisp".into(),
                version: "1.0.16".into(),
                description: "underscore -> UPCASE -> CamelCase conversion of names".into(),
                depends: vec!["dash".into(), "s".into()],
                source: "third_party/string-inflection/string-inflection.el".into(),
            },
            LispToCore::DefineSetting {
                id: 7,
                name: "toy-width".into(),
                kind: Sexp::sym("int"),
                default: Value::Int(80),
                doc: "How wide.".into(),
                local: true,
                source: SourceLoc {
                    file: "/Users/me/pkg/toy.rkt".into(),
                    line: 4,
                },
                package: Some("/Users/me/pkg/toy.rkt".into()),
            },
            LispToCore::DefineSetting {
                id: 8,
                name: "my-theme".into(),
                kind: Sexp::list([Sexp::sym("choice"), Sexp::str("ember"), Sexp::str("paper")]),
                default: Value::nil(),
                doc: String::new(),
                local: false,
                source: SourceLoc {
                    file: "init.rkt".into(),
                    line: 2,
                },
                package: None,
            },
            LispToCore::Query {
                package: None,
                id: 9,
                buffer: 1,
                query: Query::Setting {
                    name: "fill-column".into(),
                },
                invoke: None,
            },
            LispToCore::DefinePackage {
                id: 6,
                name: "toy".into(),
                kind: "lisp".into(),
                version: "0.1".into(),
                description: String::new(),
                depends: Vec::new(),
                source: "/Users/me/pkg/toy.rkt".into(),
            },
            LispToCore::LabelKey {
                id: 4,
                layer: "evil-leader".into(),
                key: "SPC b".into(),
                label: Some("Buffer".into()),
                package: None,
                invoke: None,
            },
            LispToCore::DefineFace {
                id: 8,
                name: "my-face".into(),
                doc: "Mine.".into(),
                inherit: Some("keyword".into()),
                foreground: vec!["#112233".into(), "#445566".into()],
                background: vec!["error".into()],
                italic: Some(false),
                bold: Some(true),
                package: Some("toy.rkt".into()),
            },
            LispToCore::DefineFace {
                id: 9,
                name: "plain".into(),
                doc: String::new(),
                inherit: None,
                foreground: Vec::new(),
                background: Vec::new(),
                italic: None,
                bold: None,
                package: None,
            },
            LispToCore::LabelKey {
                id: 5,
                layer: "evil-leader".into(),
                key: "SPC b".into(),
                label: None,
                package: Some("toy".into()),
                invoke: None,
            },
            LispToCore::Message {
                text: "init.rkt:3: oops".into(),
                echo: true,
            },
            LispToCore::Message {
                text: "init.rkt:4: bind-key rejected".into(),
                echo: false,
            },
            LispToCore::RunCommand {
                id: 57,
                invoke: None,
                buffer: None,
                command: "set-font".into(),
                args: vec![Value::Str("JuliaMono".into()), Value::Int(14)],
                prefix_arg: None,
                package: Some("/home/me/.edom/init.rkt".into()),
                original: false,
            },
            LispToCore::GcPause {
                us: 850,
                major: false,
            },
            LispToCore::PackageLoaded {
                name: "foo".into(),
                error: None,
            },
            LispToCore::PackageLoaded {
                name: "foo".into(),
                error: Some(WireError::new(
                    "load-failed",
                    "foo.rkt:3: unbound identifier",
                )),
            },
            LispToCore::File {
                id: 65,
                op: "write".into(),
                path: "/notes/a.txt".into(),
                data: Some("caf\u{e9}".into()),
                invoke: Some(4),
                package: Some("pkg".into()),
            },
            LispToCore::Net {
                id: 66,
                url: "https://example.com/a?b=c".into(),
                invoke: Some(4),
                package: Some("pkg".into()),
            },
            LispToCore::RunCommand {
                id: 50,
                invoke: Some(7),
                buffer: Some(1),
                command: "web-click".into(),
                args: vec![Value::Int(14)],
                prefix_arg: None,
                package: None,
                original: false,
            },
            LispToCore::RunCommand {
                id: 51,
                invoke: Some(7),
                buffer: None,
                command: "next-line".into(),
                args: Vec::new(),
                prefix_arg: Some(-3),
                package: None,
                original: false,
            },
            LispToCore::CreateBuffer {
                id: 52,
                invoke: Some(7),
                name: "*outline*".into(),
                text: "Guide\n".into(),
                show: true,
                package: None,
            },
            LispToCore::CreateBuffer {
                id: 53,
                invoke: None,
                name: "notes".into(),
                text: String::new(),
                show: false,
                package: None,
            },
            LispToCore::Query {
                package: None,
                id: 54,
                buffer: 1,
                query: Query::Buffers,
                invoke: None,
            },
            LispToCore::Query {
                package: None,
                id: 55,
                buffer: 1,
                query: Query::Elements {
                    root: None,
                    matching: ElementMatch::Role(vec!["heading".into()]),
                    attrs: vec!["id".into()],
                    limit: 100,
                    after: None,
                },
                invoke: None,
            },
            LispToCore::Query {
                package: None,
                id: 56,
                buffer: 1,
                query: Query::Elements {
                    root: Some(9),
                    matching: ElementMatch::Tag(vec!["a".into(), "button".into()]),
                    attrs: Vec::new(),
                    limit: 2,
                    after: Some(31),
                },
                invoke: None,
            },
            // Version 22: the chain a request is made in, and a buffer's package.
            LispToCore::Chain {
                id: 60,
                principals: vec!["pkg/x.rkt".into(), "remote-control".into()],
            },
            LispToCore::CreateBuffer {
                id: 60,
                invoke: None,
                name: "*x*".into(),
                text: String::new(),
                show: true,
                package: Some("pkg/x.rkt".into()),
            },
            LispToCore::DefineFunction {
                id: 4,
                name: "toy-greet".into(),
                doc: "Greet.".into(),
                source: SourceLoc {
                    file: "toy.rkt".into(),
                    line: 3,
                },
                effect: Effect::Reversible,
                package: Some("toy.rkt".into()),
            },
            LispToCore::Call {
                id: 5,
                invoke: Some(7),
                function: "toy-greet".into(),
                args: vec![Value::Str("Ada".into()), Value::Int(2)],
                package: None,
            },
            LispToCore::DefineHook {
                id: 8,
                name: "toy-done-functions".into(),
                doc: "Run when done.".into(),
                args: vec!["buffer".into(), "what".into()],
                owner_only: true,
                package: Some("toy.rkt".into()),
            },
            LispToCore::RunHook {
                id: 9,
                invoke: Some(7),
                name: "toy-done-functions".into(),
                args: vec![Value::Int(1), Value::Str("x".into())],
                package: None,
            },
            LispToCore::ProvideService {
                id: 10,
                service: "annotate".into(),
                function: "toy-annotate".into(),
                package: Some("toy.rkt".into()),
            },
            LispToCore::ServiceSet {
                id: 11,
                invoke: None,
                service: "mode-name".into(),
                buffer: Some(3),
                value: Value::Str("Toy".into()),
                package: None,
            },
            LispToCore::Done {
                id: 7,
                result: Ok(Value::List(vec![Value::Int(1), Value::Str("a".into())])),
            },
        ]
    }

    #[test]
    fn core_messages_roundtrip_through_text() {
        for message in core_samples() {
            let text = message.to_sexp().to_string();
            let back = CoreToLisp::from_sexp(&Sexp::parse(&text).unwrap()).unwrap();
            assert_eq!(back, message, "text was {text}");
        }
    }

    #[test]
    fn lisp_messages_roundtrip_through_text() {
        for message in lisp_samples() {
            let text = message.to_sexp().to_string();
            let back = LispToCore::from_sexp(&Sexp::parse(&text).unwrap()).unwrap();
            assert_eq!(back, message, "text was {text}");
        }
    }

    /// The examples in docs/reference/protocol.md must decode to what they say.
    #[test]
    fn documented_examples_decode() {
        let lisp = |text: &str| LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap();
        let core = |text: &str| CoreToLisp::from_sexp(&Sexp::parse(text).unwrap()).unwrap();

        assert_eq!(
            core("(invoke (id 7) (command \"upcase-word\") (args ()) (buffer 1) (point 12) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"),
            core_samples()[1]
        );
        assert_eq!(
            lisp("(ops (id 32) (invoke 7) (buffer 1) (list (delete 8 12) (insert 8 \"WORD\") (set-point 12) (set-prop 8 12 \"face\" \"bold\")))"),
            LispToCore::Ops {
                package: None,
                id: 32,
                invoke: Some(7),
                buffer: 1,
                base: None,
                ops: vec![
                    Op::Delete { start: 8, end: 12 },
                    Op::Insert { pos: 8, text: "WORD".into() },
                    Op::SetPoint { pos: 12 },
                    Op::SetProp { start: 8, end: 12, name: "face".into(), value: Value::Str("bold".into()) },
                ],
            }
        );
        assert_eq!(
            lisp("(query (id 36) (buffer 1) (get char-after 3))"),
            LispToCore::Query {
                package: None,
                id: 36,
                buffer: 1,
                query: Query::CharAfter { pos: 3 },
                invoke: None,
            }
        );
        assert_eq!(
            lisp("(done (id 7) (ok))"),
            LispToCore::Done {
                id: 7,
                result: Ok(Value::nil())
            }
        );
        assert_eq!(lisp("(ready)"), LispToCore::Ready);
        // Version 13 (decision 0065).
        assert_eq!(
            lisp("(package-loaded (name \"foo\") (ok))"),
            LispToCore::PackageLoaded {
                name: "foo".into(),
                error: None
            }
        );
        assert_eq!(
            core("(load-package (name \"foo\") (dir \"/d\") (main \"foo.rkt\") (files (\"foo.rkt\" \"ab\")) (grants))"),
            CoreToLisp::LoadPackage {
                name: "foo".into(),
                dir: "/d".into(),
                main: "foo.rkt".into(),
                files: vec![("foo.rkt".into(), "ab".into())],
                grants: Vec::new(),
            }
        );
        assert_eq!(
            lisp("(gc-pause (us 850) (major #f))"),
            LispToCore::GcPause {
                us: 850,
                major: false
            }
        );
        assert_eq!(
            core("(hook (event \"after-change\") (txn (buffer 1) (rev 42) (source \"user\") (kind edit) (changes 1) (tree)))"),
            core_samples().last().unwrap().clone()
        );
        assert_eq!(core("(cancel (id 8))"), CoreToLisp::Cancel { id: 8 });
        assert_eq!(
            lisp("(ops (id 41) (invoke ()) (buffer 1) (base 17) (list (insert-node 4 0 (element \"p\" ((\"class\" \"note\")) (text \"see \") (element \"b\" () (text \"this\")))) (insert-node (new 0) () (text \"!\")) (set-attr (new 0) \"id\" \"n\") (set-attr 9 \"hidden\" ()) (move-node 9 (new 0) ()) (move-node 9 4 2) (remove-node 9) (set-position 12 3)))"),
            lisp_samples()[15]
        );
        assert_eq!(
            lisp("(query (id 1) (buffer 1) (get element-by-id 4 \"main\"))"),
            LispToCore::Query {
                package: None,
                id: 1,
                buffer: 1,
                query: Query::ElementById {
                    root: 4,
                    id: "main".into()
                },
                invoke: None,
            }
        );
        assert_eq!(
            lisp("(subscribe (id 40) (event \"after-change\"))"),
            lisp_samples()[14]
        );
        // Version 11: a named handler, and the hooks sent to it.
        assert_eq!(
            lisp("(subscribe (id 9) (event \"after-save-hook\") (handler 3) (function \"note-saved\") (package \"pkg/toy.rkt\"))"),
            LispToCore::Subscribe {
                id: 9,
                event: "after-save-hook".into(),
                handler: Some(3),
                function: Some("note-saved".into()),
                package: Some("pkg/toy.rkt".into()),
                buffer: None,
            }
        );
        assert_eq!(
            lisp("(unsubscribe (id 10) (handler 3))"),
            LispToCore::Unsubscribe { id: 10, handler: 3 }
        );
        assert_eq!(
            core("(hook (event \"after-save-hook\") (handlers 2) (args 12 \"/tmp/a b\"))"),
            CoreToLisp::Event {
                event: "after-save-hook".into(),
                handlers: vec![2],
                args: vec![Value::Int(12), Value::Str("/tmp/a b".into())],
                run: None,
            }
        );
        // Version 16: the hook's run.
        assert_eq!(
            core("(hook (event \"prog-mode-hook\") (handlers 4) (args 3) (invoke 41) (buffer 3))"),
            CoreToLisp::Event {
                event: "prog-mode-hook".into(),
                handlers: vec![4],
                args: vec![Value::Int(3)],
                run: Some(HookRun {
                    invoke: 41,
                    buffer: 3,
                }),
            }
        );

        // Version 3.
        let samples = lisp_samples();
        let added = &samples[version_3_start(&samples)..][..7];
        assert_eq!(
            lisp("(run-command (id 50) (invoke 7) (buffer 1) (command \"web-click\") (args (14)) (prefix-arg ()))"),
            added[0]
        );
        // `buffer` and `args` may be left out.
        assert_eq!(
            lisp("(run-command (id 51) (invoke 7) (command \"next-line\") (prefix-arg -3))"),
            added[1]
        );
        assert_eq!(
            lisp("(create-buffer (id 52) (invoke 7) (name \"*outline*\") (text \"Guide\\n\") (show #t))"),
            added[2]
        );
        assert_eq!(
            lisp("(create-buffer (id 53) (invoke ()) (name \"notes\"))"),
            added[3]
        );
        assert_eq!(lisp("(query (id 54) (buffer 1) (get buffers))"), added[4]);
        assert_eq!(
            lisp("(query (id 55) (buffer 1) (get elements () (role \"heading\") (\"id\") 100 ()))"),
            added[5]
        );
        assert_eq!(
            lisp("(query (id 56) (buffer 1) (get elements 9 (tag \"a\" \"button\") () 2 31))"),
            added[6]
        );
        match core("(invoke (id 9) (command \"upcase-word\") (args ()) (buffer 1) (point 0) (point-max 4) (rev 6) (focus 1) (prefix-arg ()) (deadline-ms 4) (request 50))") {
            CoreToLisp::Invoke(invoke) => assert_eq!(invoke.request, Some(50)),
            other => panic!("{other:?}"),
        }
    }

    /// Version 7's query of the packages (decision 0039), and version 20's invoke of a query.
    #[test]
    fn the_packages_query_encodes_and_decodes() {
        let message = LispToCore::Query {
            package: None,
            id: 58,
            buffer: 1,
            query: Query::Packages,
            invoke: None,
        };
        let text = "(query (id 58) (buffer 1) (get packages))";
        // Version 20: the invoke that asks, when there is one.
        let asked = LispToCore::Query {
            package: None,
            id: 59,
            buffer: 1,
            query: Query::Point,
            invoke: Some(4),
        };
        let encoded = asked.to_sexp().to_string();
        assert_eq!(encoded, "(query (id 59) (buffer 1) (get point) (invoke 4))");
        assert_eq!(
            LispToCore::from_sexp(&Sexp::parse(&encoded).unwrap()).unwrap(),
            asked
        );
        assert_eq!(message.to_sexp().to_string(), text);
        assert_eq!(
            LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap(),
            message
        );
    }

    /// Version 10's settings (decision 0055).
    #[test]
    fn settings_encode_and_decode() {
        let text = "(define-setting (id 7) (name \"toy-width\") (type (list-of int)) (default (1 2)) (doc \"How wide.\") (local #f) (source \"toy.rkt\" 4) (package \"toy.rkt\"))";
        let message = LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap();
        assert_eq!(message.to_sexp().to_string(), text);
        assert_eq!(message.request_id(), Some(7));
        let query = "(query (id 9) (buffer 1) (get setting \"helia-author\"))";
        assert_eq!(
            LispToCore::from_sexp(&Sexp::parse(query).unwrap()).unwrap(),
            LispToCore::Query {
                package: None,
                id: 9,
                buffer: 1,
                query: Query::Setting {
                    name: "helia-author".into()
                },
                invoke: None,
            }
        );
        let note = "(setting (name \"s/s-x\") (value #t))";
        assert_eq!(
            CoreToLisp::from_sexp(&Sexp::parse(note).unwrap()).unwrap(),
            CoreToLisp::Setting {
                name: "s/s-x".into(),
                value: Value::Bool(true)
            }
        );
    }

    /// Version 15 (decisions 0094, 0095): a prompt outside an invoke, with its package; the
    /// readers' new kinds and fields; the region query.
    #[test]
    fn version_15_round_trips() {
        let texts = [
            r#"(read-from-minibuffer (id 4) (invoke ()) (prompt "Q: ") (initial "") (candidates ()) (require-match #f) (kind secret) (package "init.rkt"))"#,
            r#"(read-from-minibuffer (id 5) (invoke 3) (prompt "File: ") (initial "") (candidates ()) (require-match #t) (kind file) (dir "/tmp") (default "/tmp/x"))"#,
            "(query (id 6) (buffer 1) (get region))",
        ];
        for text in texts {
            let message = LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap();
            assert_eq!(message.to_sexp().to_string(), text);
        }
        match LispToCore::from_sexp(&Sexp::parse(texts[0]).unwrap()).unwrap() {
            LispToCore::ReadFromMinibuffer {
                invoke, package, ..
            } => {
                assert_eq!(invoke, None);
                assert_eq!(package.as_deref(), Some("init.rkt"));
            }
            other => panic!("{other:?}"),
        }
        match LispToCore::from_sexp(&Sexp::parse(texts[1]).unwrap()).unwrap() {
            LispToCore::ReadFromMinibuffer {
                invoke,
                dir,
                default,
                kind,
                ..
            } => {
                assert_eq!(invoke, Some(3));
                assert_eq!(dir.as_deref(), Some("/tmp"));
                assert_eq!(default.as_deref(), Some("/tmp/x"));
                assert_eq!(kind.as_deref(), Some("file"));
            }
            other => panic!("{other:?}"),
        }
    }

    /// Version 14 (decisions 0075 to 0079): prompts that answer, advice's depth, mode
    /// bodies, setting types. Each text is what lisp/runtime/wire.rkt writes.
    #[test]
    fn version_14_messages_encode_and_decode() {
        let lisp_texts = [
            "(advise (id 3) (name \"x\") (kind command) (how filter-args) (handler 7) (depth -100))",
            "(read-from-minibuffer (id 4) (invoke 9) (prompt \"Q: \") (initial \"\") (candidates (\"a\" (\"b\" \"n\"))) (require-match #t) (kind y-or-n))",
            "(define-derived-mode (id 5) (name \"a-mode\") (parent ()) (doc \"\") (mode-name \"\") (layer ()) (source \"f\" 1) (body #t))",
            "(query (id 6) (buffer 1) (get setting-type \"theme\"))",
        ];
        for text in lisp_texts {
            let message = LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap();
            assert_eq!(message.to_sexp().to_string(), text);
            assert!(message.request_id().is_some(), "{text}");
        }
        match LispToCore::from_sexp(&Sexp::parse(lisp_texts[1]).unwrap()).unwrap() {
            LispToCore::ReadFromMinibuffer {
                candidates,
                require_match,
                kind,
                history,
                ..
            } => {
                assert_eq!(
                    candidates,
                    vec![("a".into(), None), ("b".into(), Some("n".into()))]
                );
                assert!(require_match);
                assert_eq!(kind.as_deref(), Some("y-or-n"));
                assert_eq!(history, None);
            }
            other => panic!("{other:?}"),
        }
        // A runtime of before sends no depth and no body.
        assert!(matches!(
            LispToCore::from_sexp(
                &Sexp::parse(
                    "(advise (id 3) (name \"x\") (kind command) (how around) (handler 7))"
                )
                .unwrap()
            )
            .unwrap(),
            LispToCore::Advise { depth: 0, .. }
        ));
    }

    /// Version 13 (decisions 0060 to 0062): advice, derived modes, local hooks, the
    /// `major-mode` query. Each text is what lisp/runtime/wire.rkt writes, byte for byte.
    #[test]
    fn version_13_messages_encode_and_decode() {
        let lisp_texts = [
            "(advise (id 3) (name \"forward-char\") (kind command) (how around) (handler 7) (function \"twice\") (package \"init.rkt\"))",
            "(advise (id 4) (name \"helper\") (kind function) (how before) (handler 8))",
            "(unadvise (id 5) (handler 7))",
            "(define-derived-mode (id 6) (name \"toy-mode\") (parent \"text-mode\") (doc \"Toys.\") (mode-name \"Toy\") (layer ()) (source \"toy.rkt\" 2) (package \"toy.rkt\"))",
            "(define-derived-mode (id 7) (name \"base-mode\") (parent ()) (doc \"\") (mode-name \"Base\") (layer \"base\") (source \"toy.rkt\" 3))",
            "(subscribe (id 8) (event \"after-save-hook\") (handler 3) (function \"f\") (buffer 12))",
            "(run-command (id 9) (invoke 4) (buffer ()) (command \"forward-char\") (args ()) (prefix-arg 2) (original #t))",
            "(query (id 10) (buffer 1) (get major-mode))",
        ];
        for text in lisp_texts {
            let message = LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap();
            assert_eq!(message.to_sexp().to_string(), text);
            assert!(message.request_id().is_some(), "{text}");
        }
        assert!(matches!(
            LispToCore::from_sexp(&Sexp::parse(lisp_texts[6]).unwrap()).unwrap(),
            LispToCore::RunCommand { original: true, .. }
        ));
        // A runtime of before leaves `original` out: the advice runs.
        assert!(matches!(
            LispToCore::from_sexp(
                &Sexp::parse("(run-command (id 9) (invoke 4) (command \"x\"))").unwrap()
            )
            .unwrap(),
            LispToCore::RunCommand {
                original: false,
                ..
            }
        ));
        let core_texts = [
            "(invoke (id 1) (command \"forward-char\") (args ()) (buffer 1) (point 0) (point-max 3) (rev 2) (focus 1) (prefix-arg ()) (deadline-ms 50) (advice 7 8))",
            "(advice-state (inactive 7 9))",
            "(advice-state (inactive))",
        ];
        for text in core_texts {
            let message = CoreToLisp::from_sexp(&Sexp::parse(text).unwrap()).unwrap();
            assert_eq!(message.to_sexp().to_string(), text);
        }
        match CoreToLisp::from_sexp(&Sexp::parse(core_texts[0]).unwrap()).unwrap() {
            CoreToLisp::Invoke(invoke) => assert_eq!(invoke.advice, vec![7, 8]),
            other => panic!("{other:?}"),
        }
    }

    /// Version 22: an invoke's chain goes over the wire and back, and none is written
    /// for the owner's.
    #[test]
    fn an_invokes_chain_round_trips() {
        let invoke = |chain: Vec<String>| {
            CoreToLisp::Invoke(Invoke {
                id: 9,
                command: "c".into(),
                args: Vec::new(),
                buffer: 1,
                point: 0,
                point_max: 0,
                rev: 0,
                focus: 1,
                prefix_arg: None,
                deadline_ms: 1,
                request: None,
                advice: Vec::new(),
                chain,
                function: false,
            })
        };
        let theirs = invoke(vec!["pkg/p.rkt".into(), "pkg/q.rkt".into()]);
        let text = theirs.to_sexp().to_string();
        assert!(
            text.ends_with("(chain \"pkg/p.rkt\" \"pkg/q.rkt\"))"),
            "{text}"
        );
        assert_eq!(
            CoreToLisp::from_sexp(&Sexp::parse(&text).unwrap()).unwrap(),
            theirs
        );
        assert!(!invoke(Vec::new()).to_sexp().to_string().contains("chain"));
    }

    /// Where the version 3 samples start among `samples`: at the `run-command` with id 50.
    fn version_3_start(samples: &[LispToCore]) -> usize {
        samples
            .iter()
            .position(|m| matches!(m, LispToCore::RunCommand { id: 50, .. }))
            .expect("the version 3 samples")
    }

    /// The texts lisp/runtime/tests/wire-test.rkt expects the Racket encoder to produce,
    /// byte for byte.
    #[test]
    fn version_3_messages_encode_as_the_racket_side_does() {
        let samples = lisp_samples();
        let texts: Vec<String> = samples[version_3_start(&samples)..][..7]
            .iter()
            .map(|message| message.to_sexp().to_string())
            .collect();
        assert_eq!(
            texts,
            [
                "(run-command (id 50) (invoke 7) (buffer 1) (command \"web-click\") (args (14)) (prefix-arg ()))",
                "(run-command (id 51) (invoke 7) (buffer ()) (command \"next-line\") (args ()) (prefix-arg -3))",
                "(create-buffer (id 52) (invoke 7) (name \"*outline*\") (text \"Guide\\n\") (show #t))",
                "(create-buffer (id 53) (invoke ()) (name \"notes\") (text \"\") (show #f))",
                "(query (id 54) (buffer 1) (get buffers))",
                "(query (id 55) (buffer 1) (get elements () (role \"heading\") (\"id\") 100 ()))",
                "(query (id 56) (buffer 1) (get elements 9 (tag \"a\" \"button\") () 2 31))",
            ]
        );
        // An invoke names the request it serves only when it serves one.
        let invokes: Vec<String> = core_samples()[1..3]
            .iter()
            .map(|message| message.to_sexp().to_string())
            .collect();
        assert!(invokes[0].ends_with("(deadline-ms 4))"), "{}", invokes[0]);
        assert!(
            invokes[1].ends_with("(deadline-ms 0) (request 50))"),
            "{}",
            invokes[1]
        );
    }

    #[test]
    fn field_order_is_irrelevant_and_unknown_fields_are_ignored() {
        let text =
            "(bind-key (future 1 2 3) (command \"c\") (key \"C-c u\") (layer \"global\") (id 2))";
        assert_eq!(
            LispToCore::from_sexp(&Sexp::parse(text).unwrap()).unwrap(),
            LispToCore::BindKey {
                id: 2,
                layer: "global".into(),
                key: "C-c u".into(),
                command: "c".into(),
                label: None,
                package: None,
                invoke: None,
            }
        );
    }

    #[test]
    fn unknown_tags_are_distinguished_from_malformed_messages() {
        let decode = |text: &str| LispToCore::from_sexp(&Sexp::parse(text).unwrap());
        assert_eq!(
            decode("(frobnicate (id 1))"),
            Err(DecodeError::UnknownTag("frobnicate".into()))
        );
        assert_eq!(decode("42"), Err(DecodeError::NotAMessage));
        assert_eq!(decode("()"), Err(DecodeError::NotAMessage));
        assert_eq!(decode("(\"ops\")"), Err(DecodeError::NotAMessage));
    }

    #[test]
    fn malformed_requests_keep_their_id_for_the_error_reply() {
        let decode = |text: &str| LispToCore::from_sexp(&Sexp::parse(text).unwrap());
        for text in [
            "(query (id 9) (buffer 1) (get nonsense))",
            "(query (id 9) (buffer 1) (get char-after -1))",
            "(query (id 9) (get point))",
            "(ops (id 9) (invoke ()) (buffer 1) (list (insert \"x\" 0)))",
            "(define-command (id 9) (name \"n\") (effect magical) (doc \"\") (source \"f\" 1))",
            "(bind-key (id 9) (layer global) (key \"a\") (command \"c\"))",
            "(run-command (id 9) (command \"c\"))",
            "(run-command (id 9) (invoke 7) (command c))",
            "(create-buffer (id 9) (invoke ()) (name 3))",
            "(query (id 9) (buffer 1) (get elements () (class \"x\") () 10 ()))",
            "(query (id 9) (buffer 1) (get elements () (role heading) () 10 ()))",
        ] {
            match decode(text) {
                Err(DecodeError::Malformed { id, .. }) => assert_eq!(id, Some(9), "{text}"),
                other => panic!("{text} decoded to {other:?}"),
            }
        }
        assert!(matches!(
            decode("(done (ok))"),
            Err(DecodeError::Malformed { id: None, .. })
        ));
    }

    #[test]
    fn effects_roundtrip_by_name() {
        for effect in Effect::ALL {
            assert_eq!(Effect::parse(effect.as_str()), Some(effect));
        }
        assert_eq!(Effect::parse("Pure"), None);
    }

    #[test]
    fn effect_classes_are_ordered_and_a_class_permits_what_is_no_stronger() {
        // `ALL` lists the classes weakest first.
        for (i, outer) in Effect::ALL.into_iter().enumerate() {
            for (j, inner) in Effect::ALL.into_iter().enumerate() {
                assert_eq!(outer.permits(inner), j <= i, "{outer} running {inner}");
            }
        }
        assert!(Effect::External.permits(Effect::External));
        assert!(Effect::Reversible.permits(Effect::Local));
        assert!(!Effect::Local.permits(Effect::External));
        assert!(!Effect::Pure.permits(Effect::Local));
    }
}
