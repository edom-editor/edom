//! The package itself, its events and its services (`edom_core::package`, decisions 0056
//! and 0090).
//!
//! A package is a [`NativePackage`]: a [`Manifest`] and what enabling, disabling and a
//! changed setting do. It subscribes to [`event`]s with [`Ed::add_hook`] and answers
//! [`service`]s with [`Ed::provide`]; each event and service names, through [`Hook`] and
//! [`Provide`], the function a package hands over. An event's handler is lent `&mut Ed`;
//! a service that only answers a question is lent `&Ed`.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::package::{Event, Service};
use edom_core::{
    AnnotationRequest, BackgroundWaker, BufferId, Category, Editor, ModeLineJob, NodeId, Value,
    WireError,
};

use crate::Ed;

pub use edom_core::package::{
    Access, Feature, MajorMode, Manifest, Power, SettingKind, SettingSpec, SPECIAL_MODE,
    TABULATED_LIST_MODE, TEXT_MODE,
};

/// A package compiled into edom: a crate under `packages/` hands one to the list of
/// packages (`packages/builtin`), which registers it.
#[derive(Clone)]
pub struct NativePackage {
    pub manifest: fn() -> Manifest,
    /// Register commands, layers, keys, hooks, services, modes and state. Settings that
    /// differ from their defaults are handed over after it, through `on_set`.
    pub enable: fn(&mut Ed<'_>) -> Result<(), WireError>,
    /// Anything to do before what `enable` registered is taken back (optional).
    pub disable: Option<fn(&mut Ed<'_>)>,
    /// A setting, named, changed: its new value (checked against the manifest) is read
    /// with [`Ed::setting`]. Called after `enable` for every setting set (not nil, which is
    /// unset) to a value other than its default, and whenever one changes while enabled. Only for what must happen at once
    /// (a file read, a thread started): a value the package uses later it reads when it
    /// uses it, and keeps no copy (decision 0054). An error refuses the value and puts the
    /// old one back.
    pub on_set: Option<OnSetFn>,
}

/// What a package does when one of its settings, named, changed ([`NativePackage::on_set`]).
pub type OnSetFn = fn(&mut Ed<'_>, &str) -> Result<(), WireError>;

impl NativePackage {
    /// The core's form of it, which [`crate::host::register`] hands to the editor.
    pub(crate) fn into_core(self) -> edom_core::NativePackage {
        let NativePackage {
            manifest,
            enable,
            disable,
            on_set,
        } = self;
        edom_core::NativePackage {
            manifest,
            enable: Arc::new(move |editor: &mut Editor| enable(&mut Ed::new(editor))),
            disable: disable.map(|disable| -> edom_core::package::DisableFn {
                Arc::new(move |editor: &mut Editor| disable(&mut Ed::new(editor)))
            }),
            on_set: on_set.map(|on_set| -> edom_core::package::OnSetFn {
                Arc::new(move |editor: &mut Editor, key: &str| on_set(&mut Ed::new(editor), key))
            }),
        }
    }
}

/// An event a package subscribes to with [`Ed::add_hook`]: one of the core's ([`event`]),
/// or one a package defines with [`Ed::define_hook`] and runs itself with [`Ed::run_hook`]
/// (decisions 0148, 0186).
///
/// A package defines an event with a type of its own:
///
/// ```ignore
/// /// Run after the head of a repository changed, with the repository.
/// pub struct HeadChanged;
/// impl Hook for HeadChanged {
///     const NAME: &'static str = "vc-head-changed-functions";
///     const DOC: &'static str = "Run after the head of a repository changed.";
///     const ARGS: &'static [&'static str] = &["repository"];
///     type Args = (PathBuf,);
///     type Function = fn(&mut Ed<'_>, &Path);
/// }
/// ```
///
/// Packages that depend on its crate subscribe to it as to the core's; Lisp and Elisp hear
/// it with `add-hook`, their functions called with [`Hook::Args`] as values. Its
/// subscribers run as their packages, and only while they are enabled.
pub trait Hook: 'static {
    /// Its name, as `list-packages`, describe-variable and Lisp's `add-hook` say it.
    const NAME: &'static str;
    /// What it is for, for describe-variable.
    const DOC: &'static str = "";
    /// The names of what a run carries, in the order of [`Hook::Args`]: what Lisp's
    /// functions are called with.
    const ARGS: &'static [&'static str] = &[];
    /// Only the owner's code hears it: what a run carries is the owner's to know, so no
    /// guarded package's function is added to it, granted or not (spec/packages/model.md
    /// R84).
    const OWNER_ONLY: bool = false;
    /// What a run carries, as values every language reads ([`HookArgs`]): a tuple of
    /// [`ToValue`]s, `()` for nothing.
    type Args: HookArgs;
    /// The handler: a function of the editor and what the event carries.
    type Function: Clone + Send + Sync + 'static;
    #[doc(hidden)]
    fn adapt(handler: Self::Function) -> Box<dyn Any + Send + Sync> {
        Box::new(handler)
    }
}

/// A value of the wire that a hook's run carries to Lisp (decision 0186).
pub trait ToValue {
    fn to_value(&self) -> Value;
}

impl ToValue for Value {
    fn to_value(&self) -> Value {
        self.clone()
    }
}
impl ToValue for bool {
    fn to_value(&self) -> Value {
        Value::Bool(*self)
    }
}
impl ToValue for i64 {
    fn to_value(&self) -> Value {
        Value::Int(*self)
    }
}
/// A buffer's id (`BufferId`) is a `u64`.
impl ToValue for u64 {
    fn to_value(&self) -> Value {
        Value::Int(i64::try_from(*self).unwrap_or(i64::MAX))
    }
}
impl ToValue for usize {
    fn to_value(&self) -> Value {
        Value::Int(i64::try_from(*self).unwrap_or(i64::MAX))
    }
}
impl ToValue for str {
    fn to_value(&self) -> Value {
        Value::Str(self.to_owned())
    }
}
impl ToValue for String {
    fn to_value(&self) -> Value {
        Value::Str(self.clone())
    }
}
impl ToValue for Path {
    fn to_value(&self) -> Value {
        Value::Str(self.to_string_lossy().into_owned())
    }
}
impl ToValue for PathBuf {
    fn to_value(&self) -> Value {
        self.as_path().to_value()
    }
}
impl<T: ToValue + ?Sized> ToValue for &T {
    fn to_value(&self) -> Value {
        (**self).to_value()
    }
}
impl<T: ToValue> ToValue for Option<T> {
    fn to_value(&self) -> Value {
        self.as_ref().map_or_else(Value::nil, ToValue::to_value)
    }
}
impl<T: ToValue> ToValue for Vec<T> {
    fn to_value(&self) -> Value {
        Value::List(self.iter().map(ToValue::to_value).collect())
    }
}

/// What a hook's run carries, as the values Lisp's functions are called with: `()` or a
/// tuple of up to four [`ToValue`]s.
pub trait HookArgs {
    fn values(&self) -> Vec<Value>;
}

impl HookArgs for () {
    fn values(&self) -> Vec<Value> {
        Vec::new()
    }
}

macro_rules! hook_args {
    ($(($($t:ident $i:tt),+))*) => {$(
        impl<$($t: ToValue),+> HookArgs for ($($t,)+) {
            fn values(&self) -> Vec<Value> {
                vec![$(self.$i.to_value()),+]
            }
        }
    )*};
}

hook_args! {
    (A 0)
    (A 0, B 1)
    (A 0, B 1, C 2)
    (A 0, B 1, C 2, D 3)
}

/// A service a package provides with [`Ed::provide`]: one the core asks ([`service`]), or
/// one a package defines and asks itself with [`Ed::providers`] (decision 0148).
///
/// ```ignore
/// /// What a buffer of a version control package is.
/// pub struct VcBuffer;
/// impl Provide for VcBuffer {
///     const NAME: &'static str = "vc-buffer";
///     type Function = fn(&Ed<'_>, BufferId) -> Option<VcBufferInfo>;
/// }
/// ```
pub trait Provide: 'static {
    /// Its name, for `list-packages`.
    const NAME: &'static str;
    /// The provider: a function of the editor and the question's arguments.
    type Function: Clone + Send + Sync + 'static;
    #[doc(hidden)]
    fn adapt(provider: Self::Function) -> Box<dyn Any + Send + Sync> {
        Box::new(provider)
    }
}

/// The events, as types to subscribe with: `ed.add_hook::<event::AfterSave>(f)`. Each
/// one's [`Hook::Function`] says what it is called with.
pub mod event {
    pub use edom_core::package::event::*;
}

/// The services, as types to provide: `ed.provide::<service::Directory>(f)`. Each one's
/// [`Provide::Function`] says what it is asked with and answers.
pub mod service {
    pub use edom_core::package::service::{
        Annotate, BufferIcon, BufferJob, DefaultDirectory, Directory, ExportBusy, FocusLayer,
        HoldQuit, KeepInSession, ModeLineClick, ModeName, OpenDirectory, PreviewPlace, Questions,
        Revert, Save, UrlCandidates, UrlKeywords, WatchesFile,
    };

    use crate::Ed;

    /// A package's questions to the owner, asked between commands
    /// ([`Questions`]).
    #[derive(Clone, Copy)]
    pub struct Asker {
        /// Whether a question waits to be asked.
        pub pending: fn(&Ed<'_>) -> bool,
        /// Ask the waiting question, if any.
        pub ask: fn(&mut Ed<'_>),
    }
}

/// `Hook` for events: `Name: mut (arg: Type, ...) -> Out, args Args;` lends the handler
/// `&mut Ed`; `Args` is what Lisp's functions are called with (the core runs these
/// itself, and sends the values).
macro_rules! hooks {
    ($($ty:ident: mut ($($a:ident: $t:ty),*) $(-> $r:ty)?, args $args:ty;)*) => {$(
        impl Hook for event::$ty {
            const NAME: &'static str = <event::$ty as Event>::NAME;
            const DOC: &'static str = info_of(<event::$ty as Event>::NAME).doc;
            const ARGS: &'static [&'static str] = info_of(<event::$ty as Event>::NAME).args;
            const OWNER_ONLY: bool = info_of(<event::$ty as Event>::NAME).owner_only;
            type Args = $args;
            type Function = fn(&mut Ed<'_>, $($t),*) $(-> $r)?;
            fn adapt(handler: Self::Function) -> Box<dyn Any + Send + Sync> {
                let handler: <Self as Event>::Handler =
                    Arc::new(move |editor: &mut Editor, $($a: $t),*| {
                        handler(&mut Ed::new(editor), $($a),*)
                    });
                Box::new(handler)
            }
        }
    )*};
}

/// `Provide` for services: `mut` lends the provider `&mut Ed`, `ref` lends it `&Ed`.
macro_rules! provides {
    (@one $ty:ident mut ($($a:ident: $t:ty),*) $(-> $r:ty)?) => {
        impl Provide for service::$ty {
            const NAME: &'static str = <service::$ty as Service>::NAME;
            type Function = fn(&mut Ed<'_>, $($t),*) $(-> $r)?;
            fn adapt(provider: Self::Function) -> Box<dyn Any + Send + Sync> {
                let provider: <Self as Service>::Provider =
                    Arc::new(move |editor: &mut Editor, $($a: $t),*| {
                        provider(&mut Ed::new(editor), $($a),*)
                    });
                Box::new(provider)
            }
        }
    };
    (@one $ty:ident ref ($($a:ident: $t:ty),*) $(-> $r:ty)?) => {
        impl Provide for service::$ty {
            const NAME: &'static str = <service::$ty as Service>::NAME;
            type Function = fn(&Ed<'_>, $($t),*) $(-> $r)?;
            fn adapt(provider: Self::Function) -> Box<dyn Any + Send + Sync> {
                let provider: <Self as Service>::Provider =
                    Arc::new(move |editor: &Editor, $($a: $t),*| {
                        provider(&Ed::shared(editor), $($a),*)
                    });
                Box::new(provider)
            }
        }
    };
    ($($ty:ident: $kind:ident ($($a:ident: $t:ty),*) $(-> $r:ty)?;)*) => {$(
        provides!(@one $ty $kind ($($a: $t),*) $(-> $r)?);
    )*};
}

/// The core's event named `name`, at compile time.
const fn info_of(name: &str) -> edom_core::package::EventInfo {
    let events = edom_core::package::EVENTS;
    let mut i = 0;
    while i < events.len() {
        if same(events[i].name, name) {
            return events[i];
        }
        i += 1;
    }
    panic!("no event of that name")
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

hooks! {
    PreCommand: mut (), args ();
    PostCommand: mut (), args ();
    AfterLispBatch: mut (), args ();
    BackgroundPoll: mut () -> bool, args ();
    Waker: mut (waker: &BackgroundWaker), args ();
    KillBuffer: mut (buffer: BufferId), args (BufferId,);
    VisitFile: mut (buffer: BufferId), args (BufferId,);
    AutoMode: mut (buffer: BufferId, path: &Path), args (BufferId, PathBuf);
    FindFile: mut (buffer: BufferId), args (BufferId,);
    RenameFile: mut (buffer: BufferId), args (BufferId,);
    FileChangedOnDisk: mut (buffer: BufferId, text: Option<&str>), args (BufferId, Option<String>);
    AfterWrite: mut (buffer: BufferId), args (BufferId,);
    AfterSave: mut (buffer: BufferId), args (BufferId,);
    TrustChanged: mut (), args ();
    TrustDeclined: mut (path: &Path), args (PathBuf,);
    ProjectEnvChanged: mut (root: &Path), args (PathBuf,);
    ProjectEnvReady: mut (), args ();
    TerminalCommandEnd: mut (buffer: BufferId), args (BufferId,);
    AfterExport: mut (buffer: BufferId), args (BufferId,);
    FilesChanged: mut (), args ();
    WindowConfigurationChange: mut (), args ();
    WindowSelectionChange: mut (), args ();
    FocusIn: mut (), args ();
    ModeChange: mut (mode: &str, buffer: BufferId, on: bool), args (String, BufferId, bool);
    AfterChangeMajorMode: mut (buffer: BufferId), args (BufferId,);
    AfterInit: mut (), args ();
    AfterLoad: mut (file: &str), args (String,);
    TrampCleanupConnection: mut (prefix: &str), args (String,);
}

provides! {
    HoldQuit: ref () -> bool;
    Save: mut (buffer: BufferId) -> Option<Result<(), WireError>>;
    BufferJob: ref (buffer: BufferId) -> Option<ModeLineJob>;
    ModeLineClick: ref (buffer: BufferId, part: &str) -> Option<(String, Option<i64>)>;
    ModeName: ref (buffer: BufferId) -> Option<&'static str>;
    FocusLayer: ref (layer: &str, buffer: BufferId) -> Option<bool>;
    Directory: ref (buffer: BufferId) -> Option<PathBuf>;
    OpenDirectory: mut (workspace: NodeId, dir: &Path) -> Option<Result<BufferId, WireError>>;
    Revert: mut (buffer: BufferId) -> Option<Result<(), WireError>>;
    WatchesFile: ref (buffer: BufferId) -> bool;
    DefaultDirectory: ref (buffer: BufferId) -> Option<PathBuf>;
    KeepInSession: ref (buffer: BufferId) -> Option<bool>;
    BufferIcon: ref (buffer: BufferId) -> Option<&'static str>;
    UrlKeywords: ref () -> Vec<(String, String)>;
    UrlCandidates: ref () -> Vec<(String, String, Option<String>)>;
    PreviewPlace: ref (category: &Category, name: &str) -> Option<(PathBuf, usize)>;
    ExportBusy: ref (buffer: BufferId) -> Option<String>;
    Annotate: ref (request: &AnnotationRequest<'_>) -> Option<String>;
}

impl Provide for service::Questions {
    const NAME: &'static str = <service::Questions as Service>::NAME;
    type Function = service::Asker;
    fn adapt(asker: service::Asker) -> Box<dyn Any + Send + Sync> {
        let service::Asker { pending, ask } = asker;
        Box::new(edom_core::package::service::Asker {
            pending: Arc::new(move |editor: &Editor| pending(&Ed::shared(editor))),
            ask: Arc::new(move |editor: &mut Editor| ask(&mut Ed::new(editor))),
        })
    }
}
