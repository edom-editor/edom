//! Events and services: the two ways the core calls into packages (decision 0056).
//!
//! - An **event** is something that happened, which any number of subscribers hear: a
//!   buffer was saved (`after-save-hook`), a command ended (`post-command-hook`). Each has
//!   an Emacs-style name and a docstring ([`EVENTS`]), is listed and described by
//!   describe-variable, and most can be subscribed to from Lisp (`add-hook`, protocol 11).
//!   A package subscribes with [`Editor::add_hook`], typed by the event:
//!   `ed.add_hook::<event::AfterSave>(|ed, buffer| ...)`.
//! - A **service** is a question the core asks, which a package answers: whether a save is
//!   the package's ([`service::Save`]), the directory a buffer shows
//!   ([`service::Directory`]). A package provides one with [`Editor::provide`],
//!   `ed.provide::<service::Directory>(|ed, buffer| ...)`. Several packages may provide the
//!   same service (each answers for its own buffers or layers); they are asked in the order
//!   they registered and the first answer counts, except where a service gathers every
//!   answer (URL keywords).
//!
//! Both are recorded against the package whose code registers them, run only while it is
//! enabled, and go when it is disabled.
//!
//! The registry is keyed by the type that names an event or a service, so a package
//! defines its own as well (decision 0148): the package API's `Hook` and `Provide` hand
//! its functions to [`Editor::register_hook`] as they are, and the package that defined
//! it runs them ([`Editor::registered_hooks`], [`Editor::run_registered`]). The core never
//! names those types.

use std::any::{Any, TypeId};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_protocol::{BufferId, Value, WireError};

use crate::browse::BackgroundWaker;
use crate::editor::Editor;
use crate::mode_line::ModeLineJob;
use crate::tree::NodeId;

use super::{UrlCandidate, PACKAGE_ERROR};

/// Something that happens, which packages subscribe to ([`Editor::add_hook`]).
pub trait Event: 'static {
    /// What a subscriber is: a function of the editor and what the event carries.
    type Handler: Clone + Send + Sync + 'static;
    /// Its name, as Lisp's `add-hook` and describe-variable know it.
    const NAME: &'static str;
}

/// A question packages answer ([`Editor::provide`]).
pub trait Service: 'static {
    /// What a provider is: a function of the editor and the question's arguments.
    type Provider: Clone + Send + Sync + 'static;
    /// Its name, for `list-packages`.
    const NAME: &'static str;
}

/// One event as describe-variable and Lisp know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventInfo {
    /// The Emacs-style name: `after-save-hook`.
    pub name: &'static str,
    pub doc: &'static str,
    /// What a Lisp handler is called with, in order (`buffer`, `path`); a handler may also
    /// take nothing.
    pub args: &'static [&'static str],
    /// Whether Lisp may subscribe (`add-hook`). Events that come many times a second
    /// (background polling) are for native packages only.
    pub lisp: bool,
    /// Whether only the owner's code hears it: what it carries is the owner's to know (the
    /// directories he declined to trust, the hosts he reaches), so no guarded principal
    /// subscribes to it, granted or not (spec/packages/model.md#R84).
    pub owner_only: bool,
}

macro_rules! events {
    ($(
        $(#[doc = $doc:literal])+
        $ty:ident = $name:literal ($($arg:literal),*) lisp: $lisp:literal,
            $(owner_only: $owner:literal,)?
            handler: fn($($a:ty),*) $(-> $r:ty)?;
    )*) => {
        /// The events, as types to subscribe with: `ed.add_hook::<event::AfterSave>(f)`.
        pub mod event {
            #[allow(unused_imports)]
            use super::*;
            $(
                $(#[doc = $doc])+
                pub struct $ty;
                impl Event for $ty {
                    type Handler = Arc<dyn Fn($($a),*) $(-> $r)? + Send + Sync>;
                    const NAME: &'static str = $name;
                }
            )*
        }

        /// Every event of the core, in the order they are listed.
        pub const EVENTS: &[EventInfo] = &[$(
            EventInfo {
                name: $name,
                doc: concat!($($doc, "\n"),+),
                args: &[$($arg),*],
                lisp: $lisp,
                owner_only: false $(|| $owner)?,
            },
        )*];
    };
}

events! {
    /// Run before every command the owner runs (the outermost one, not those it runs in
    /// turn), as Emacs's command loop runs it before each command.
    PreCommand = "pre-command-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after every command the owner ran (the outermost one, not those it ran in turn).
    PostCommand = "post-command-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after a batch of Lisp edits applied outside a command (an init file, a hook
    /// handler).
    AfterLispBatch = "after-lisp-batch-hook" () lisp: false, handler: fn(&mut Editor);
    /// Run with edom's other background work, between frames: says whether anything
    /// changed that should be drawn. For native packages only.
    BackgroundPoll = "background-poll-hook" () lisp: false, handler: fn(&mut Editor) -> bool;
    /// Run when the front end gives the editor a way to wake it from another thread. For
    /// native packages only.
    Waker = "background-waker-hook" () lisp: false,
        handler: fn(&mut Editor, &BackgroundWaker);
    /// Run when a buffer is about to be killed, with the buffer.
    KillBuffer = "kill-buffer-hook" ("buffer") lisp: true, handler: fn(&mut Editor, BufferId);
    /// Run when a buffer visits a file from now on (opened, or written to a new name), with
    /// the buffer.
    VisitFile = "after-set-visited-file-name-hook" ("buffer") lisp: true,
        handler: fn(&mut Editor, BufferId);
    /// Run when a buffer visits a file at a path from now on (visited, written to a new
    /// name, moved), with the buffer and the path: a package gives it its mode (agda2-mode
    /// for a file of Agda's).
    AutoMode = "auto-mode-hook" ("buffer", "path") lisp: true,
        handler: fn(&mut Editor, BufferId, &Path);
    /// Run after a file was opened for the owner and its buffer made current (find-file
    /// and the like), with the buffer.
    FindFile = "find-file-hook" ("buffer") lisp: true, handler: fn(&mut Editor, BufferId);
    /// Run after the file a buffer visits was moved or renamed under it, with the buffer.
    RenameFile = "after-rename-file-hook" ("buffer") lisp: true,
        handler: fn(&mut Editor, BufferId);
    /// Run when the file of a buffer a package watches itself ([`service::WatchesFile`])
    /// changed on disk, with the buffer and what the file holds now (its bytes as UTF-8,
    /// what is not replaced), or nothing when it is gone: auto-revert's watcher looks at it
    /// whatever the modes, and the package brings the change into the buffer (decision
    /// 0196). For native packages only.
    FileChangedOnDisk = "file-changed-on-disk-functions" ("buffer", "text") lisp: false,
        handler: fn(&mut Editor, BufferId, Option<&str>);
    /// Run after edom itself wrote a buffer's file (no package took the save over), with
    /// the buffer.
    AfterWrite = "after-write-file-hook" ("buffer") lisp: true,
        handler: fn(&mut Editor, BufferId);
    /// Run after a buffer's file was saved, by edom or by a package, with the buffer.
    AfterSave = "after-save-hook" ("buffer") lisp: true, handler: fn(&mut Editor, BufferId);
    /// Run after a directory became trusted.
    TrustChanged = "trust-changed-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after the owner declined to trust a directory, with the directory.
    TrustDeclined = "trust-declined-functions" ("path") lisp: true, owner_only: true,
        handler: fn(&mut Editor, &Path);
    /// Run after the project environment of a directory changed (the provider computed it
    /// again and it differs), with the directory of the file that governs it (`.envrc`):
    /// what runs there was started in the old one (decision 0179).
    ProjectEnvChanged = "project-env-changed-functions" ("root") lisp: true,
        handler: fn(&mut Editor, &Path);
    /// Run after the project environment provider finished computing an environment: what
    /// waited for one (a language server) may start now.
    ProjectEnvReady = "project-env-ready-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after a command run in a terminal ended (the shell said so), with the
    /// terminal's buffer: it may have committed or switched branches.
    TerminalCommandEnd = "terminal-command-end-hook" ("buffer") lisp: true,
        handler: fn(&mut Editor, BufferId);
    /// Run after a list of places was exported to a buffer, or listed there again, with
    /// the buffer (PICK-0014); the wgrep package makes it editable.
    AfterExport = "embark-after-export-hook" ("buffer") lisp: true,
        handler: fn(&mut Editor, BufferId);
    /// Run after a command moved, copied, made or deleted files: views of directories read
    /// them again.
    FilesChanged = "files-changed-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after a command changed the windows shown: one was split off or deleted, or
    /// another workspace's windows are shown.
    WindowConfigurationChange = "window-configuration-change-hook" () lisp: true,
        handler: fn(&mut Editor);
    /// Run after a command selected another window.
    WindowSelectionChange = "window-selection-change-functions" () lisp: true,
        handler: fn(&mut Editor);
    /// Run after a frame (a window of the app) got the focus.
    FocusIn = "focus-in-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after a minor mode was turned on or off, with the mode's name, the buffer (for a
    /// global mode the current one) and whether it is on now. Lisp subscribes to one mode's
    /// `NAME-hook` instead (decision 0057).
    ModeChange = "after-mode-change-hook" ("mode", "buffer", "on") lisp: true,
        handler: fn(&mut Editor, &str, BufferId, bool);
    /// Run after a buffer was turned to a major mode, once its mode's hooks and its
    /// parents' have run (decision 0061), with the buffer.
    AfterChangeMajorMode = "after-change-major-mode-hook" ("buffer") lisp: true,
        handler: fn(&mut Editor, BufferId);
    /// Run once the init files have loaded (Emacs's `after-init-hook`), or at once in a
    /// session that has none: what a package does at startup that the owner's init may
    /// change first (decision 0151).
    AfterInit = "after-init-hook" () lisp: true, handler: fn(&mut Editor);
    /// Run after a package `use-package` declared has loaded (Emacs's
    /// `after-load-functions`), with its name: what a package does once to the buffers
    /// there were before it loaded (decision 0191).
    AfterLoad = "after-load-functions" ("file") lisp: true, handler: fn(&mut Editor, &str);
    /// Run after a connection to a host was cleaned up (`tramp-cleanup-connection`), with
    /// its canonical prefix (`/ssh:USER@HOST:`); current buffer unchanged
    /// (spec/platform/remote-files.md#R27).
    TrampCleanupConnection = "tramp-cleanup-connection-hook" ("prefix") lisp: true,
        owner_only: true, handler: fn(&mut Editor, &str);
}

/// The event Lisp's `after-change-functions` is: a transaction was logged. The Lisp host
/// sends it (protocol 2's `hook`); natively there is no subscriber.
pub const AFTER_CHANGE_FUNCTIONS: EventInfo = EventInfo {
    name: "after-change-functions",
    doc: "Run after a transaction was logged (an edit, an undo, a change to the tree), with \
          the runtime's record of it: buffer, revision, source, kind, changes and tree. For \
          Lisp; handlers run between commands, never during one.\n",
    args: &["change"],
    lisp: true,
    owner_only: false,
};

/// The event a Lisp timer's function is subscribed to (decision 0139): the core runs one
/// handler of it when that handler's timer is due, never all of them.
pub const TIMER_EVENT_HANDLER: EventInfo = EventInfo {
    name: crate::timers::TIMER_EVENT,
    doc: "What runs the timers of run-with-timer and run-with-idle-timer: each timer's \
          function, called by its own timer only, as an invoke with the current buffer \
          current. Lisp's run-with-timer subscribes to it; add-hook of it runs nothing.\n",
    args: &["timer"],
    lisp: true,
    owner_only: false,
};

/// The event a run the Lisp started ends on (decision 0191): the core runs the one handler
/// the run named, with how it ended, never all of them.
pub const COMPILATION_EXIT_HANDLER: EventInfo = EventInfo {
    name: crate::lisp_library::COMPILATION_EXIT_EVENT,
    doc: "What ends a run of compilation-start: the function that started it, called by its \
          own run only, with its exit code, whether it was stopped at its time budget, \
          whether it was cancelled, why it could not start, and whether its program was \
          not found. Lisp's compilation-start subscribes to it; add-hook of it runs nothing.\n",
    args: &["code", "timed-out", "cancelled", "failed", "not-found"],
    lisp: true,
    owner_only: false,
};

/// The services, as types to provide: `ed.provide::<service::Directory>(f)`.
pub mod service {
    use super::*;

    macro_rules! services {
        ($(
            $(#[doc = $doc:literal])+
            $ty:ident = $name:literal: fn($($a:ty),*) $(-> $r:ty)?;
        )*) => {
            $(
                $(#[doc = $doc])+
                pub struct $ty;
                impl Service for $ty {
                    type Provider = Arc<dyn Fn($($a),*) $(-> $r)? + Send + Sync>;
                    const NAME: &'static str = $name;
                }
            )*
        };
    }

    /// A package's questions to the owner, asked between commands.
    #[derive(Clone)]
    pub struct Asker {
        /// Whether a question waits to be asked.
        pub pending: Arc<dyn Fn(&Editor) -> bool + Send + Sync>,
        /// Ask the waiting question, if any.
        pub ask: Arc<dyn Fn(&mut Editor) + Send + Sync>,
    }

    /// Questions a package asks between commands (envrc's "trust this .envrc?").
    pub struct Questions;
    impl Service for Questions {
        type Provider = Asker;
        const NAME: &'static str = "questions";
    }

    services! {
        /// Whether a quit is held (a save is out).
        HoldQuit = "hold-quit": fn(&Editor) -> bool;
        /// A buffer is to be saved: `Some` takes the save over (a sync replica writes it).
        Save = "save": fn(&mut Editor, BufferId) -> Option<Result<(), WireError>>;
        /// The long job working for a buffer, for its mode line.
        BufferJob = "buffer-job": fn(&Editor, BufferId) -> Option<ModeLineJob>;
        /// The command a click on a part of a buffer's mode line the core draws runs, in
        /// place of the core's own (decision 0150): the part's name (`dir`, `name`,
        /// `position`, ...) and the command with its prefix argument. Dired takes `dir`.
        ModeLineClick = "mode-line-click":
            fn(&Editor, BufferId, &str) -> Option<(String, Option<i64>)>;
        /// The name of the mode of a buffer visiting a file, for its mode line (helia's
        /// `Helia` for an entry).
        ModeName = "mode-name": fn(&Editor, BufferId) -> Option<&'static str>;
        /// Whether a context layer (`base`, without its state suffix) of the package applies
        /// in a buffer: `None` when the layer is not the package's.
        FocusLayer = "focus-layer": fn(&Editor, &str, BufferId) -> Option<bool>;
        /// The directory a buffer of the package shows (a dired listing).
        Directory = "directory": fn(&Editor, BufferId) -> Option<PathBuf>;
        /// Show a directory in a buffer of the workspace (made, or listed again), not made
        /// current: find-file on a directory, a session's directory buffer.
        OpenDirectory = "open-directory":
            fn(&mut Editor, NodeId, &Path) -> Option<Result<BufferId, WireError>>;
        /// `revert-buffer` in a buffer of the package: `Some` when the package redraws it.
        Revert = "revert": fn(&mut Editor, BufferId) -> Option<Result<(), WireError>>;
        /// Whether the package keeps a buffer in step with its file itself (helia's sync
        /// replica): auto-revert's watcher hands what changes on disk to
        /// [`event::FileChangedOnDisk`] instead of reverting, and the question before an
        /// edit and the one before a save leave the buffer alone (FILES-0016, decision
        /// 0196).
        WatchesFile = "watches-file": fn(&Editor, BufferId) -> bool;
        /// The default directory of a buffer of the package that visits no file (a
        /// version control view's repository): where commands run from it work.
        DefaultDirectory = "default-directory": fn(&Editor, BufferId) -> Option<PathBuf>;
        /// Whether sessions keep a buffer of the package (`desktop-save-buffer`): `Some(false)`
        /// for one read again from elsewhere or that belongs to a command that has gone (a
        /// version control view, a message being written).
        KeepInSession = "keep-in-session": fn(&Editor, BufferId) -> Option<bool>;
        /// The shape of the icon the mode line draws before a buffer of the package's name
        /// (`branch` for a version control view), one `ui.css` knows.
        BufferIcon = "buffer-icon": fn(&Editor, BufferId) -> Option<&'static str>;
        /// Keywords that name URLs as the first word typed at `browse-url` and the URL
        /// prompt: `(keyword, URL)`. Every provider's are gathered.
        UrlKeywords = "url-keywords": fn(&Editor) -> Vec<(String, String)>;
        /// Pages the URL prompt offers while something is typed: `(name, URL, title)`.
        /// Every provider's are gathered.
        UrlCandidates = "url-candidates": fn(&Editor) -> Vec<UrlCandidate>;
        /// Where a candidate of a prompt of this category goes, for the picker's preview: a
        /// file and a line counted from 1 (a file's bookmark).
        PreviewPlace = "preview-place":
            fn(&Editor, &crate::minibuffer::Category, &str) -> Option<(PathBuf, usize)>;
        /// Why the export in a buffer may not be listed again now (edits not yet written
        /// back), or `None`.
        ExportBusy = "export-busy": fn(&Editor, BufferId) -> Option<String>;
        /// What to show beside a candidate of a prompt of a category annotators annotate
        /// (the marginalia package, decision 0058): `None` when the provider has nothing for
        /// it (the candidate's own annotation is shown when no provider answers), an empty
        /// string to show nothing at all. Asked only for the candidates shown.
        Annotate = "annotate":
            fn(&Editor, &crate::minibuffer::AnnotationRequest<'_>) -> Option<String>;
    }
}

/// A Lisp function subscribed to an event (protocol 11's `subscribe` with a handler).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LispHook {
    /// The runtime's id for it.
    pub handler: i64,
    pub event: String,
    /// Its name as Lisp prints it, for describe-variable.
    pub function: String,
    /// The runtime loader's name for the file that added it (its principal).
    pub package: Option<String>,
    /// The buffer of a local hook (decision 0062, Emacs's `LOCAL` argument): it runs only
    /// for that buffer's events, before the hook's global functions, and goes with the
    /// buffer. `None` for a global one.
    pub buffer: Option<BufferId>,
}

/// An event for the Lisp runtime: its name, the handlers to run and what they are called
/// with.
#[derive(Debug, Clone, PartialEq)]
pub struct LispHookCall {
    pub event: String,
    pub handlers: Vec<i64>,
    pub args: Vec<Value>,
    /// The buffer the event is of, current while the handlers run (decision 0122): the
    /// buffer its first argument names, else the buffer current when it fired.
    pub buffer: BufferId,
    /// How many runs of the same hook for the same buffer caused this one, one inside
    /// another: 0 for a run nothing of the hook's caused ([`HOOK_DEPTH_MAX`]).
    pub depth: usize,
}

/// How deep a hook's run caused by a run of the same hook for the same buffer may go
/// (spec/input/settings-hooks-modes.md#R64): a `foo-mode-hook` function that turns
/// `foo-mode` on again runs the hook this many times, not for ever.
pub const HOOK_DEPTH_MAX: usize = 8;

/// The most Lisp functions a hook runs for one buffer, global and local together (R63).
pub const HOOK_HANDLERS_MAX: usize = 256;

/// The most functions of one hook a principal other than the owner holds, for one buffer
/// (global and local together): the rest are the owner's to take
/// (spec/input/settings-hooks-modes.md#R90).
pub const HOOK_HANDLERS_PER_PRINCIPAL: usize = 64;

/// The most hooks the packages may define, native and Lisp together.
pub const DEFINED_HOOKS_MAX: usize = 1_000;

/// The most arguments a hook's run carries.
pub const HOOK_ARGS_MAX: usize = 16;

/// A hook a package defined (package model step 8): its name, doc and the names of what a
/// run carries, as describe-variable and every language know it, and who defined it. Its
/// package runs it; any language hears it (`add-hook`), as model R80 and R83 allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinedHook {
    pub info: EventInfo,
    pub owner: crate::function::FunctionOwner,
}

/// What a package says of a hook it defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookSpec {
    pub name: String,
    pub doc: String,
    /// What its functions are called with, by name, in order.
    pub args: Vec<String>,
    /// Only the owner's code hears it (model R84).
    pub owner_only: bool,
}

/// `args` kept for the life of the process, as [`EventInfo`] holds them.
fn intern_args(args: &[String]) -> &'static [&'static str] {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static LISTS: OnceLock<Mutex<HashMap<Vec<&'static str>, &'static [&'static str]>>> =
        OnceLock::new();
    let key: Vec<&'static str> = args
        .iter()
        .map(|a| crate::lisp_settings::intern(a))
        .collect();
    let mut lists = LISTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(found) = lists.get(&key) {
        return found;
    }
    let kept: &'static [&'static str] = Box::leak(key.clone().into_boxed_slice());
    lists.insert(key, kept);
    kept
}

/// The subscribers and providers of every package, in registration order, and the Lisp
/// runtime's subscriptions.
#[derive(Default)]
pub(crate) struct Hooks {
    native: Vec<Registered>,
    /// The hooks packages defined (package model step 8): a native package's
    /// ([`Editor::define_native_hook`]) and a Lisp package's ([`Editor::define_lisp_hook`]).
    pub(crate) defined: Vec<DefinedHook>,
    /// The services Lisp answers later, and the answers Lisp pushed (decision 0186).
    pub(crate) lisp_services: super::lisp_services::LispServices,
    pub(crate) lisp: Vec<LispHook>,
    /// Events fired for Lisp handlers and not yet sent.
    pending: Vec<LispHookCall>,
    /// The native runs of hooks going on now, innermost last: each hook's name and the
    /// buffer it runs for (R64).
    running: Vec<(&'static str, BufferId)>,
    /// The run of a hook whose Lisp functions are making the requests served now (set by
    /// the host around them): its name, buffer and depth (R64).
    pub(crate) cause: Option<(String, BufferId, usize)>,
    /// The current workspace's windows and the selected one when the last command ended.
    pub(crate) windows_seen: (Vec<crate::window::WindowId>, crate::window::WindowId),
}

/// Whether a registration subscribes to an event or provides a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    Event,
    Service,
}

/// What a package registered: a subscriber of an event or a provider of a service, under
/// the type that names it and the name `list-packages` and describe-variable say.
struct Registered {
    package: &'static str,
    id: TypeId,
    name: &'static str,
    kind: HookKind,
    function: Box<dyn Any + Send + Sync>,
}

impl Hooks {
    /// Drop what package `key` registered, and the hooks it defined (model R6).
    pub(crate) fn forget_package(&mut self, key: &str) {
        self.native.retain(|r| r.package != key);
        self.defined
            .retain(|d| d.owner != crate::function::FunctionOwner::Native(key.to_owned()));
    }

    fn of<T: Clone + 'static>(&self, id: TypeId) -> impl Iterator<Item = (&'static str, T)> + '_ {
        self.native
            .iter()
            .filter(move |r| r.id == id)
            .filter_map(|r| {
                r.function
                    .downcast_ref::<T>()
                    .map(|f| (r.package, f.clone()))
            })
    }
}

impl Editor {
    /// Subscribe to event `E` for the package whose code runs now:
    /// `ed.add_hook::<event::AfterSave>(|ed, buffer| ...)`. Outside a package's code it is
    /// refused. The handler runs only while the package is enabled.
    pub fn add_hook<E: Event>(&mut self, handler: E::Handler) -> Result<(), WireError> {
        self.register_hook(
            TypeId::of::<E>(),
            E::NAME,
            HookKind::Event,
            Box::new(handler),
        )
    }

    /// Provide service `S` for the package whose code runs now:
    /// `ed.provide::<service::Directory>(|ed, buffer| ...)`. Outside a package's code it is
    /// refused. The provider is asked only while the package is enabled.
    pub fn provide<S: Service>(&mut self, provider: S::Provider) -> Result<(), WireError> {
        self.register_hook(
            TypeId::of::<S>(),
            S::NAME,
            HookKind::Service,
            Box::new(provider),
        )
    }

    /// Register `function` for the package whose code runs now, under the type `id` of an
    /// event or a service and its `name`: the core's own ([`Editor::add_hook`],
    /// [`Editor::provide`]) and those a package defines, which the core never calls and
    /// keeps as they are given (the package API's `Hook` and `Provide`, decision 0148).
    /// Outside a package's code it is refused.
    pub fn register_hook(
        &mut self,
        id: TypeId,
        name: &'static str,
        kind: HookKind,
        function: Box<dyn Any + Send + Sync>,
    ) -> Result<(), WireError> {
        let package = self.packages.recording().ok_or_else(|| {
            WireError::new(
                PACKAGE_ERROR,
                "a hook or a service is added only by a package's code",
            )
        })?;
        // Decided as the package (decision 0187, model R83, R84): the core's events are
        // anyone's but those only the owner's code hears; another package's hook, and any
        // service of the core's, only with a power its manifest declares.
        match kind {
            HookKind::Event => {
                let core = EVENTS.iter().find(|e| e.name == name);
                let owner = self.hook_owner(name).and_then(|o| match o {
                    crate::function::FunctionOwner::Native(p)
                    | crate::function::FunctionOwner::Lisp(p) => Some(p),
                    crate::function::FunctionOwner::Core => None,
                });
                self.decide_native(crate::principal::RequestKind::Subscribe {
                    name,
                    owner: owner.as_deref(),
                    core: core.is_some(),
                    owner_only: core.is_some_and(|e| e.owner_only),
                })?;
            }
            HookKind::Service => {
                self.decide_native(crate::principal::RequestKind::Provide { service: name })?;
            }
        }
        self.packages.hooks.native.push(Registered {
            package,
            id,
            name,
            kind,
            function,
        });
        Ok(())
    }

    /// What the enabled packages registered under the type `id`, which is a `T`, with the
    /// package of each, in registration order: the subscribers of an event or the providers
    /// of a service a package defines ([`Editor::register_hook`]).
    pub fn registered_hooks<T: Clone + 'static>(&self, id: TypeId) -> Vec<(&'static str, T)> {
        self.packages
            .hooks
            .of::<T>(id)
            .filter(|(name, _)| self.packages.enabled(name))
            .collect()
    }

    /// Run `f` as package `package`, which registered it ([`Editor::registered_hooks`]):
    /// what it registers and runs meanwhile is its own.
    pub fn run_registered<R>(
        &mut self,
        package: &'static str,
        f: impl FnOnce(&mut Editor) -> R,
    ) -> R {
        self.as_package(package, f)
    }

    /// The enabled packages' subscribers to `E`, in registration order.
    pub(crate) fn hooks_of<E: Event>(&self) -> Vec<(&'static str, E::Handler)> {
        self.packages
            .hooks
            .of::<E::Handler>(TypeId::of::<E>())
            .filter(|(name, _)| self.packages.enabled(name))
            .collect()
    }

    /// The enabled packages' providers of `S`, in registration order.
    pub(crate) fn providers_of<S: Service>(&self) -> Vec<(&'static str, S::Provider)> {
        self.packages
            .hooks
            .of::<S::Provider>(TypeId::of::<S>())
            .filter(|(name, _)| self.packages.enabled(name))
            .collect()
    }

    /// The events and services package `name` registered, by name, sorted.
    pub(crate) fn package_hook_names(&self, name: &str) -> (Vec<&'static str>, Vec<&'static str>) {
        let mut events = Vec::new();
        let mut services = Vec::new();
        for r in self
            .packages
            .hooks
            .native
            .iter()
            .filter(|r| r.package == name)
        {
            let list = match r.kind {
                HookKind::Event => &mut events,
                HookKind::Service => &mut services,
            };
            if !list.contains(&r.name) {
                list.push(r.name);
            }
        }
        events.sort_unstable();
        services.sort_unstable();
        (events, services)
    }

    /// Run event `E`'s subscribers, each as its package, with `call`; then queue it for the
    /// Lisp handlers subscribed to it, with `args`.
    pub(crate) fn run_hook<E: Event>(
        &mut self,
        args: Vec<Value>,
        call: impl Fn(&mut Editor, E::Handler),
    ) {
        let handlers = self.hooks_of::<E>();
        if !handlers.is_empty() {
            let buffer = self.event_buffer(E::NAME, &args);
            if self.hook_depth(E::NAME, buffer) >= HOOK_DEPTH_MAX {
                self.say_hook_too_deep(E::NAME);
                return;
            }
            self.packages.hooks.running.push((E::NAME, buffer));
            // The list is taken when the event starts; a subscriber whose package an
            // earlier one disabled meanwhile does not run (spec/packages/api.md#R36).
            for (name, f) in handlers {
                if !self.packages.enabled(name) {
                    continue;
                }
                self.as_package(name, |ed| call(ed, f));
            }
            self.packages.hooks.running.pop();
        }
        self.queue_lisp_hook(E::NAME, args);
    }

    /// How many runs of hook `event` for `buffer` this run would be inside of: native runs
    /// on the stack, or the depth of the run whose Lisp functions ask now, plus one.
    fn hook_depth(&self, event: &str, buffer: BufferId) -> usize {
        let hooks = &self.packages.hooks;
        let native = hooks
            .running
            .iter()
            .filter(|(name, b)| *name == event && *b == buffer)
            .count();
        let lisp = match &hooks.cause {
            Some((name, b, depth)) if name == event && *b == buffer => depth + 1,
            _ => 0,
        };
        native.max(lisp)
    }

    fn say_hook_too_deep(&mut self, event: &str) {
        self.set_message(format!(
            "Error in {event}: it runs itself more than {HOOK_DEPTH_MAX} deep"
        ));
    }

    /// Say that the requests served now are made by the Lisp functions of a run of hook
    /// `event` for `buffer` at `depth` (`None` when they are not): a run of the same hook
    /// they cause is one deeper ([`HOOK_DEPTH_MAX`]). The host sets it around a request.
    pub fn set_hook_cause(&mut self, cause: Option<(String, BufferId, usize)>) {
        self.packages.hooks.cause = cause;
    }

    // ----- events from Lisp (protocol 11) --------------------------------------------------

    /// Every event Lisp can name: the core's ([`EVENTS`]), `after-change-functions`, and
    /// each minor mode's `NAME-hook` (decision 0057).
    pub fn events(&self) -> Vec<EventInfo> {
        let mut all: Vec<EventInfo> = EVENTS.to_vec();
        all.push(AFTER_CHANGE_FUNCTIONS);
        all.push(TIMER_EVENT_HANDLER);
        all.push(COMPILATION_EXIT_HANDLER);
        all.extend(self.mode_hook_infos());
        all.extend(self.major_mode_hook_infos());
        all.extend(
            self.packages
                .hooks
                .defined
                .iter()
                .filter(|d| self.defined_hook_live(d))
                .map(|d| d.info),
        );
        all
    }

    /// Whether a defined hook is there now: its native package enabled, its Lisp package
    /// not disabled.
    fn defined_hook_live(&self, hook: &DefinedHook) -> bool {
        use crate::function::FunctionOwner;
        match &hook.owner {
            FunctionOwner::Core => true,
            FunctionOwner::Native(package) => self.packages.enabled(package),
            FunctionOwner::Lisp(source) => self.disabled_lisp_package_of(source).is_none(),
        }
    }

    /// Who defined hook `name`: `None` for the core's own events and modes' hooks, and for
    /// a name that is no hook.
    pub fn hook_owner(&self, name: &str) -> Option<crate::function::FunctionOwner> {
        self.packages
            .hooks
            .defined
            .iter()
            .find(|d| d.info.name == name)
            .map(|d| d.owner.clone())
    }

    /// Define hook `spec` for the native package whose code runs now (`Ed::define_hook`):
    /// its runs (`Ed::run_hook`) reach the Lisp functions on it too. Outside a package's
    /// code it is refused, as is a name the core's or another package's hook has.
    pub fn define_native_hook(&mut self, spec: HookSpec) -> Result<(), WireError> {
        let package = self.packages.recording().ok_or_else(|| {
            WireError::new(PACKAGE_ERROR, "a hook is defined only by a package's code")
        })?;
        self.define_hook(
            spec,
            crate::function::FunctionOwner::Native(package.to_owned()),
        )
    }

    /// Define hook `spec` for Lisp package `package` (protocol 28's `define-hook`, the
    /// control Lisp's `define-hook`).
    pub fn define_lisp_hook(&mut self, spec: HookSpec, package: &str) -> Result<(), WireError> {
        self.define_hook(
            spec,
            crate::function::FunctionOwner::Lisp(package.to_owned()),
        )
    }

    fn define_hook(
        &mut self,
        spec: HookSpec,
        owner: crate::function::FunctionOwner,
    ) -> Result<(), WireError> {
        let bad = |message: String| WireError::new(crate::minibuffer::BAD_INPUT, message);
        let name = spec.name.as_str();
        if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_whitespace) {
            return Err(bad(format!(
                "{} is no name for a hook",
                crate::unicode::shown_name(name, 200)
            )));
        }
        if spec.args.len() > HOOK_ARGS_MAX
            || spec
                .args
                .iter()
                .any(|a| a.is_empty() || a.chars().count() > 64)
            || spec.doc.chars().count() > 4_000
        {
            return Err(bad(format!(
                "{name}: a hook's doc is at most 4000 characters and its arguments at most \
                 {HOOK_ARGS_MAX} names"
            )));
        }
        let core = EVENTS.iter().any(|e| e.name == name)
            || name == AFTER_CHANGE_FUNCTIONS.name
            || name == TIMER_EVENT_HANDLER.name
            || name == COMPILATION_EXIT_HANDLER.name
            || self.mode_hook_infos().iter().any(|e| e.name == name)
            || self.major_mode_hook_infos().iter().any(|e| e.name == name);
        if core {
            return Err(WireError::new(
                PACKAGE_ERROR,
                format!("{name} is edom's own hook"),
            ));
        }
        let hooks = &mut self.packages.hooks.defined;
        match hooks.iter().position(|d| d.info.name == name) {
            Some(i) if hooks[i].owner != owner => {
                return Err(WireError::new(
                    PACKAGE_ERROR,
                    format!(
                        "{name} is already {}'s",
                        crate::unicode::shown_name(&hooks[i].owner.label(), 200)
                    ),
                ))
            }
            Some(i) => {
                hooks.remove(i);
            }
            None if hooks.len() >= DEFINED_HOOKS_MAX => {
                return Err(bad(format!(
                    "{DEFINED_HOOKS_MAX} hooks are defined already"
                )))
            }
            None => {}
        }
        let mut doc = spec.doc.clone();
        if !doc.ends_with('\n') {
            doc.push('\n');
        }
        let info = EventInfo {
            name: crate::lisp_settings::intern(name),
            doc: crate::lisp_settings::intern(&doc),
            args: intern_args(&spec.args),
            lisp: true,
            owner_only: spec.owner_only,
        };
        self.packages
            .hooks
            .defined
            .push(DefinedHook { info, owner });
        Ok(())
    }

    /// Run hook `name`, which a package defined: `natives` runs its native subscribers;
    /// then its Lisp functions are queued with `args` (`Ed::run_hook`). A run that its own
    /// functions caused, deeper than [`HOOK_DEPTH_MAX`], runs nothing.
    pub fn run_defined_hook(
        &mut self,
        name: &'static str,
        args: Vec<Value>,
        natives: impl FnOnce(&mut Editor),
    ) {
        let buffer = self.event_buffer(name, &args);
        if self.hook_depth(name, buffer) >= HOOK_DEPTH_MAX {
            self.say_hook_too_deep(name);
            return;
        }
        self.packages.hooks.running.push((name, buffer));
        natives(self);
        self.packages.hooks.running.pop();
        if self.hook_owner(name).is_some() {
            self.queue_lisp_hook(name, args);
        }
    }

    /// Run hook `name` with `args` for Lisp (protocol 28's `run-hook`, Emacs's
    /// `run-hook-with-args`): its Lisp functions in every runtime, once the request's
    /// command or batch is done. Decided for the request served now: only the hook's own
    /// package and the owner's code run it (model R19, [`RequestKind::RunHook`]).
    pub fn lisp_run_hook(&mut self, name: &str, args: Vec<Value>) -> Result<(), WireError> {
        let Some(info) = self.event(name).filter(|info| info.lisp) else {
            return Err(WireError::new(
                edom_protocol::error_kind::UNKNOWN_EVENT,
                format!(
                    "no hook {} (describe-variable lists them)",
                    crate::unicode::shown_name(name, 200)
                ),
            ));
        };
        if args.len() > HOOK_ARGS_MAX {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                format!("a hook's run carries at most {HOOK_ARGS_MAX} values"),
            ));
        }
        let owner = self
            .hook_owner(name)
            .and_then(|owner| self.owner_principal(&owner));
        self.decide_now(crate::principal::RequestKind::RunHook {
            name,
            owner: owner.as_deref(),
        })?;
        self.queue_lisp_hook(info.name, args);
        Ok(())
    }

    /// The event named `name`, if there is one.
    pub fn event(&self, name: &str) -> Option<EventInfo> {
        self.events().into_iter().find(|e| e.name == name)
    }

    /// Subscribe Lisp handler `handler` (the runtime's id for it, `function` its name) to
    /// event `event`, for the runtime's file `package`. Refused for an event that is not one,
    /// or one only native packages may hear. Subscribing a handler again replaces it.
    pub fn lisp_add_hook(&mut self, hook: LispHook) -> Result<(), WireError> {
        if let Some(buffer) = hook.buffer {
            self.buf(buffer)?;
        }
        let Some(info) = self.event(&hook.event) else {
            return Err(WireError::new(
                edom_protocol::error_kind::UNKNOWN_EVENT,
                format!("no hook {} (describe-variable lists them)", hook.event),
            ));
        };
        if !info.lisp {
            return Err(WireError::new(
                edom_protocol::error_kind::UNKNOWN_EVENT,
                format!("{} is for native packages only", hook.event),
            ));
        }
        // Another principal's hook is heard only with a `hook` grant, an owner-only one by
        // no guarded code (model R83, R84), decided for the package that adds the function
        // in the chain of the request served now. Timers' functions are their own.
        if hook.event != crate::timers::TIMER_EVENT {
            let owner = self
                .hook_owner(&hook.event)
                .and_then(|owner| self.owner_principal(&owner));
            let request = crate::principal::RequestKind::Subscribe {
                name: &hook.event,
                owner: owner.as_deref(),
                core: self.hook_owner(&hook.event).is_none(),
                owner_only: info.owner_only,
            };
            let adder = hook
                .package
                .as_deref()
                .and_then(|package| self.principal_of_package(package));
            match adder {
                Some(adder) => {
                    let principal = crate::principal::Principal::named(&adder);
                    self.with_principal(principal, |ed| ed.decide_now(request))?;
                }
                None => self.decide_now(request)?,
            }
        }
        // At most HOOK_HANDLERS_MAX functions run for one buffer, global and local
        // together (spec/input/settings-hooks-modes.md#R63); adding one again replaces it.
        let others: Vec<&LispHook> = self
            .packages
            .hooks
            .lisp
            .iter()
            .filter(|h| h.event == hook.event && h.handler != hook.handler)
            .collect();
        let global = others.iter().filter(|h| h.buffer.is_none()).count();
        let local = |buffer: BufferId| others.iter().filter(|h| h.buffer == Some(buffer)).count();
        let most = match hook.buffer {
            Some(buffer) => global + local(buffer),
            None => {
                global
                    + others
                        .iter()
                        .filter_map(|h| h.buffer)
                        .map(local)
                        .max()
                        .unwrap_or(0)
            }
        };
        if most >= HOOK_HANDLERS_MAX {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                format!("{} has {HOOK_HANDLERS_MAX} functions already", hook.event),
            ));
        }
        // A principal other than the owner holds at most HOOK_HANDLERS_PER_PRINCIPAL of
        // them, so that the owner's own `add-hook` always finds room (R90). Timers'
        // functions are bounded by the timers a principal may hold (principals R37).
        let principal = (hook.event != crate::timers::TIMER_EVENT)
            .then_some(hook.package.as_deref())
            .flatten()
            .and_then(|p| self.principal_of_package(p));
        if let Some(principal) = principal {
            let its = others
                .iter()
                .filter(|h| h.package.as_deref() == Some(principal.as_str()))
                .filter(|h| h.buffer.is_none() || hook.buffer.is_none() || h.buffer == hook.buffer)
                .count();
            if its >= HOOK_HANDLERS_PER_PRINCIPAL {
                return Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    format!(
                        "{} has {HOOK_HANDLERS_PER_PRINCIPAL} functions of {} already",
                        hook.event,
                        crate::unicode::shown_name(&principal, 80)
                    ),
                ));
            }
        }
        self.packages
            .hooks
            .lisp
            .retain(|h| h.handler != hook.handler);
        self.packages.hooks.lisp.push(hook);
        Ok(())
    }

    /// Unsubscribe Lisp handler `handler` (`remove-hook`). Returns whether it was
    /// subscribed.
    pub fn lisp_remove_hook(&mut self, handler: i64) -> bool {
        let before = self.packages.hooks.lisp.len();
        self.packages.hooks.lisp.retain(|h| h.handler != handler);
        before != self.packages.hooks.lisp.len()
    }

    /// Whether any Lisp handler of `event` is subscribed, in any buffer.
    pub fn has_lisp_hooks(&self, event: &str) -> bool {
        self.packages.hooks.lisp.iter().any(|h| h.event == event)
    }

    /// The Lisp handlers of `event` that run now for the current buffer
    /// ([`Editor::lisp_hook_handlers_in`]).
    pub fn lisp_hook_handlers(&self, event: &str) -> Vec<i64> {
        self.lisp_hook_handlers_in(event, Some(self.current_buffer()))
    }

    /// The Lisp handlers of `event` that run now for an event of `buffer`: those local to
    /// the buffer first, then the global ones, each in the order they were added; none of
    /// a file that is a disabled package's.
    pub fn lisp_hook_handlers_in(&self, event: &str, buffer: Option<BufferId>) -> Vec<i64> {
        let runs = |h: &&LispHook| {
            h.event == event
                && h.package
                    .as_deref()
                    .is_none_or(|source| self.disabled_lisp_package_of(source).is_none())
        };
        let hooks = &self.packages.hooks.lisp;
        let local = hooks
            .iter()
            .filter(runs)
            .filter(|h| h.buffer.is_some() && h.buffer == buffer);
        let global = hooks.iter().filter(runs).filter(|h| h.buffer.is_none());
        local.chain(global).map(|h| h.handler).collect()
    }

    /// The buffer an event with `args` is of: its first argument when the event's first
    /// argument is a buffer, else the current buffer.
    pub(crate) fn event_buffer(&self, event: &str, args: &[Value]) -> BufferId {
        let first_is_buffer = self
            .event(event)
            .is_some_and(|info| info.args.first() == Some(&"buffer"));
        match (first_is_buffer, args.first()) {
            (true, Some(Value::Int(n))) => u64::try_from(*n).unwrap_or(self.current_buffer()),
            _ => self.current_buffer(),
        }
    }

    /// A buffer that is gone takes its local hooks with it.
    pub(crate) fn lisp_hooks_forget_buffer(&mut self, buffer: BufferId) {
        self.packages
            .hooks
            .lisp
            .retain(|h| h.buffer != Some(buffer));
        self.packages.hooks.lisp_services.forget_buffer(buffer);
    }

    /// Queue event `event` for its Lisp handlers, if any run now.
    pub(crate) fn queue_lisp_hook(&mut self, event: &str, args: Vec<Value>) {
        // A package `use-package` loads on this hook loads now (decision 0065).
        self.use_package_hook_fired(event, &args);
        if self.packages.hooks.lisp.is_empty() {
            return;
        }
        let buffer = self.event_buffer(event, &args);
        let handlers = self.lisp_hook_handlers_in(event, Some(buffer));
        if handlers.is_empty() {
            return;
        }
        let depth = self.hook_depth(event, buffer);
        if depth >= HOOK_DEPTH_MAX {
            self.say_hook_too_deep(event);
            return;
        }
        self.packages.hooks.pending.push(LispHookCall {
            event: event.to_owned(),
            handlers,
            args,
            buffer,
            depth,
        });
    }

    /// Queue event `event` for exactly `handlers` (a package that loaded on it).
    pub(crate) fn queue_lisp_call(&mut self, event: String, handlers: Vec<i64>, args: Vec<Value>) {
        let buffer = self.event_buffer(&event, &args);
        let depth = self.hook_depth(&event, buffer);
        self.packages.hooks.pending.push(LispHookCall {
            event,
            handlers,
            args,
            buffer,
            depth,
        });
    }

    /// The events fired for Lisp handlers since the last call, for the host to send.
    pub fn take_lisp_hooks(&mut self) -> Vec<LispHookCall> {
        std::mem::take(&mut self.packages.hooks.pending)
    }

    /// What runs on event `name`: each package that subscribed (`package helia`) and each
    /// Lisp function (`my-saved (init.rkt)`), in order. For describe-variable.
    pub fn hook_functions(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for r in &self.packages.hooks.native {
            if r.name == name && self.packages.enabled(r.package) {
                let line = format!("package {}", r.package);
                if !out.contains(&line) {
                    out.push(line);
                }
            }
        }
        for hook in self.packages.hooks.lisp.iter().filter(|h| h.event == name) {
            let mut line = hook.function.clone();
            if let Some(buffer) = hook.buffer {
                line.push_str(&format!(" [local to buffer {buffer}]"));
            }
            if let Some(source) = &hook.package {
                line.push_str(&format!(" ({source})"));
                if self.disabled_lisp_package_of(source).is_some() {
                    line.push_str(", its package disabled");
                }
            }
            out.push(line);
        }
        out
    }

    /// `reload-init`: the old runtime's handlers go with it.
    pub(crate) fn forget_lisp_hooks(&mut self) {
        self.packages.hooks.lisp.clear();
        self.packages.hooks.pending.clear();
        self.packages
            .hooks
            .defined
            .retain(|d| !matches!(d.owner, crate::function::FunctionOwner::Lisp(_)));
        self.packages.hooks.lisp_services = Default::default();
    }
}
