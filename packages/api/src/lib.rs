//! The package API (decisions 0039, 0041, 0090): everything a package under `packages/` may
//! use of the editor, and nothing else. A package crate depends on this crate (and on
//! `edom-protocol`, the contract's types, and on the crates of other packages it uses,
//! decision 0043) and not on `edom-core`; `tests/facade.rs` checks that.
//!
//! The editor as a package sees it is [`Ed`]: every function a package hands the core (a
//! command's handler, an event's handler, a service, a prompt's answer, a mode's state) is
//! lent one, `&mut Ed` where it may change the editor and `&Ed` where it only reads it, and
//! [`Ed`]'s methods, grouped by concept, are all a package may do. The core's `Editor` is
//! not named here, and nothing here hands one out, so the compiler holds the boundary.
//!
//! The seven concepts of decision 0059 (docs/reference/lisp-api.md is the Lisp side of the same):
//!
//! - **package**: a [`package::NativePackage`] of a [`package::Manifest`], `enable`, and
//!   optionally `disable` and `on_set`; its state is `ed.set_package_state(..)`;
//! - **command**: `ed.define_command(Command::new(name, effect, doc, here!()).keys(..).run(f))`;
//! - **setting**: a [`package::SettingSpec`] of the manifest, read with
//!   `ed.setting::<T>("pkg-name")` and set with `ed.set_setting("pkg-name", value)`, one path
//!   for the core's settings and the packages';
//! - **variable**: the Lisp's own (docs/reference/lisp-api.md); a native package has settings;
//! - **keys**: `.keys(..)` of a command, or `ed.keys(layer, &[(key, command), ..])`;
//! - **hook** and **service**: `ed.add_hook::<event::E>(f)` and `ed.provide::<service::S>(f)`;
//! - **mode**: `ed.define_mode(Mode::new(..))`, `ed.define_major_mode(MajorMode::new(..))`.
//!
//! Besides those, [`Ed`] has buffers, text, files and projects, windows, prompts and
//! messages, processes, the web and the capability broker's access. Front ends and tests,
//! which hold the core's editor, lend it as an `Ed` with [`host`]. docs/reference/packages.md says how
//! to write a package.
//!
//! The API changes when this crate does; a change that breaks packages raises
//! [`PACKAGE_API_VERSION`].

mod command;
pub mod dispatch;
mod ed;
pub mod host;
pub mod job;
pub mod package;
pub mod transient;

pub use command::{Command, Function, Mode, Prompt, PromptAction, PromptFn};
pub use ed::Ed;
/// Advice (decision 0185): how it combines, its properties, and its id.
pub use edom_core::{AdviceHow, AdviceId, AdviceProps};

pub use edom_core::here;
pub use edom_core::package::PACKAGE_API_VERSION;

// The core's types, constants and functions a package names, by what they are for.
// Buffers, the tree and their text.
pub use edom_core::{
    char_pos, line_pos, Buffer, BufferId, LineEnding, LinePos, NodeId, TextSnapshot, TxnSource,
    Value, WireError, BAD_INPUT, FILE_ERROR, NODE_PRECEDENCE, READ_ONLY_PROP,
};
/// Who a request is for (spec/security/principals.md#R75): the principal a package is
/// given and hands back with work it kept, never a proof of the owner it could make
/// (spec/packages/api.md#R50). Neither the owner's runtime's proof nor a front-end event's
/// is a package's to make:
///
/// ```compile_fail
/// let _: Option<edom_api::principal::OwnerProof> = None;
/// ```
pub mod principal {
    pub use edom_core::principal::Principal;
}
// Commands, prompts and keys.
pub use edom_core::{
    AfterPrompt, AnnotationRequest, Candidate, Category, Effect, Invocation, Minibuffer,
    PathCompletion, SourceLoc, GLOBAL_LAYER, MINIBUFFER_LAYER, WEB_NORMAL_LAYER,
};
// Windows, popups and the mode line.
pub use edom_core::{
    Axis, Direction, DisplayAction, DisplaySize, ModeLineJob, Popup, PopupKind, PopupRow, Reuse,
    WindowId,
};
// Faces: what the `face` property names, defined relative to the theme (decision 0149).
pub use edom_core::{FaceColor, FaceInfo, FaceSpec, Underline};
// Files, projects and their environments.
pub use edom_core::{
    apply_env, local_time, nfc, remove_download_dir, EnvChanges, ExportedPlace, FilePlace,
    LocalTime, ProcessAccess, ProjectEnv, ProjectEnvStatus, Trust, DEFAULT_MAX_FILE_SIZE,
    PROJECT_ENV_WAIT,
};
// File names here or on a host (spec/platform/remote-files.md §3.5): a package names a file
// by a `FileName` and decides what a remote one means to it.
pub use edom_core::{
    file_local_name, file_remote_p, printed_path, ConnectionState, FileName, Hop, HopIdentity,
    Identity, LocalName, RemoteBufferState, RemoteName,
};
// Features of the core that packages build on: background work, PDFs, spelling, version
// control, language servers, the web, input methods, journals and Typst's indentation.
pub use edom_core::{
    keyword_url, typst_line_indents, BackgroundWaker, InputMethod, JournalTake, PdfArrived,
    PdfInfo, PdfSource, SpellChecker, DEFAULT_PROFILE, EXPORT_ENTRY_PROP, PRIVATE_PROFILE,
};

/// Input methods (decision 0152): a package defines one with [`Ed::define_input_method`],
/// its table read by an [`input_method::InputSource`] on a thread of its own.
pub mod input_method {
    pub use edom_core::input_method::{
        fingerprint, read_cache, write_cache, InputLoad, InputMethod, InputSource, InputTable,
        Lookup, Pair,
    };

    /// Make a method's source, lent the editor to read the package's settings.
    pub type SourceFn = fn(&crate::Ed<'_>) -> Box<dyn InputSource>;
}

/// The mode line's segments (decision 0150): what a package shows there, where, and what a
/// click runs ([`Ed::define_mode_line_segment`]).
pub mod mode_line {
    pub use edom_core::{SegmentPlace, SegmentText};

    /// What a segment shows for a buffer: a function of the editor, lent to read.
    pub type SegmentFn = fn(&crate::Ed<'_>, crate::BufferId) -> Vec<SegmentText>;
}

/// The capability broker's network access. A package fetches as a feature of its own,
/// held to a list of hosts or to the one origin the owner configured, never as the owner,
/// a page or a Lisp package (spec/packages/api.md#R50):
///
/// ```compile_fail
/// let _ = edom_api::net::NetPrincipal::Owner;
/// ```
pub mod net {
    pub use edom_core::net::{
        host_within, is_local_host, media_type, secure_or_loopback, Answer, Exchange, NetAccess,
        NetErrorKind, Request, Response,
    };

    /// Who a package's fetch or exchange is for: the core's principal of the same name,
    /// which [`NetAccess`] takes (`.into()`).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum NetPrincipal {
        /// A feature held to a list of hosts: `http:` and `https:` to one of `hosts` or a
        /// name under one, never a host on this machine or the local network.
        CoreHosts {
            what: &'static str,
            hosts: Vec<String>,
        },
        /// A feature held to the one origin the owner configured for it: exactly that
        /// scheme, host and port.
        CoreOrigin {
            what: &'static str,
            origin: edom_core::Url,
        },
    }

    impl From<NetPrincipal> for edom_core::net::NetPrincipal {
        fn from(principal: NetPrincipal) -> edom_core::net::NetPrincipal {
            match principal {
                NetPrincipal::CoreHosts { what, hosts } => {
                    edom_core::net::NetPrincipal::CoreHosts { what, hosts }
                }
                NetPrincipal::CoreOrigin { what, origin } => {
                    edom_core::net::NetPrincipal::CoreOrigin { what, origin }
                }
            }
        }
    }
}

/// JSON-RPC 2.0 connections (Emacs's jsonrpc.el): one client for every server a package
/// talks to, a Unix socket the broker checks or a child started through the process choke
/// point, framed by `Content-Length` headers or by lines ([`Ed::rpc_connect`]).
pub mod jsonrpc {
    pub use edom_core::jsonrpc::{
        Endpoint, Framing, Rpc, RpcError, RpcErrorKind, RpcEvent, MAX_MESSAGE, MAX_QUEUED,
        MAX_QUEUED_BYTES,
    };
}

/// Programs, through the process choke point, and the long-running children the editor
/// writes to and reads from. A package's programs are its feature's, by name, never the
/// owner's code's nor a Lisp package's (spec/packages/api.md#R50):
///
/// ```compile_fail
/// let _ = edom_api::process::Principal::Owner { command: None };
/// ```
///
/// ```compile_fail
/// let _ = edom_api::process::Principal::lisp("dash", None);
/// ```
pub mod process {
    pub use edom_core::process::{
        read_bounded, Child, Exit, Fired, PipedChild, ProcessCommand, ProcessErrorKind,
        ProcessHandle, Run, RunOutput, Watchdog, DEFAULT_RUN_LIMIT,
    };
    pub use edom_core::{ProcessEvent, ProcessId, ProcessStream};

    /// Who a package's program is for: its feature, by name, held to the programs its
    /// manifest lists and to the owner's trust. The core's principal of the same name,
    /// which the process choke point takes (`.into()`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Principal {
        Core(&'static str),
    }

    impl From<Principal> for edom_core::process::Principal {
        fn from(principal: Principal) -> edom_core::process::Principal {
            match principal {
                Principal::Core(feature) => edom_core::process::Principal::Core(feature),
            }
        }
    }
}

/// Process-output buffers (Emacs's `compilation-start`): a program run as a job, what it
/// prints kept and shown in a buffer of its name ([`Ed::compilation_start`]).
pub mod compile {
    pub use edom_core::compile::{CompileEnd, Streams, DEFAULT_COMPILE_CAP};

    /// A run whose output goes to a buffer: the core's, with the package's principal.
    #[derive(Debug, Clone)]
    pub struct Compile {
        /// The buffer's name, and the run's: a new run of the name replaces the one before.
        pub name: String,
        pub command: crate::process::ProcessCommand,
        pub principal: crate::process::Principal,
        pub streams: Streams,
        /// The most characters of output kept, the last.
        pub cap: usize,
        /// How long it may run; killed after.
        pub deadline: Option<std::time::Duration>,
        /// Shown as a progress reporter saying this while it runs.
        pub progress: Option<String>,
        /// Make the buffer now; else only [`crate::Ed::compilation_show`] makes it.
        pub show: bool,
    }

    impl Compile {
        /// `command` for `principal` into the buffer `name`: merged streams, 4 MiB of
        /// characters kept, no deadline, no progress, the buffer made now.
        pub fn new(
            name: impl Into<String>,
            command: crate::process::ProcessCommand,
            principal: crate::process::Principal,
        ) -> Compile {
            Compile {
                name: name.into(),
                command,
                principal,
                streams: Streams::Merged,
                cap: DEFAULT_COMPILE_CAP,
                deadline: None,
                progress: None,
                show: true,
            }
        }
    }

    impl From<Compile> for edom_core::compile::Compile {
        fn from(c: Compile) -> edom_core::compile::Compile {
            edom_core::compile::Compile {
                name: c.name,
                command: c.command,
                principal: c.principal.into(),
                streams: c.streams,
                cap: c.cap,
                deadline: c.deadline,
                progress: c.progress,
                show: c.show,
            }
        }
    }
}

/// Progress reporters and cancellation tokens for long jobs (decision 0102): what the mode
/// line shows of them, and how `C-g` and a remote-control `cancel` reach them.
pub mod progress {
    pub use edom_core::progress::{
        CancelToken, OnCancel, ProgressInfo, ProgressReporter, CANCELLED,
    };
}

/// Files, through the capability broker.
pub mod fs {
    pub use edom_core::fs::{normalize, FileAccess, FileKind, FsError, FsErrorKind, Metadata};
}

/// Evil's states and layers, to bind keys in them, and how `.` repeats a command.
pub mod evil {
    pub use edom_core::evil::{
        EvilState, RepeatType, Selection, EVIL_LEADER_LAYER, EVIL_NORMAL_LAYER,
        EVIL_STATE_PRECEDENCE, EVIL_VISUAL_LAYER,
    };
}

/// The section renderer of read-only list buffers (magit's sections), generic over what a
/// section stands for (S8).
pub mod section {
    pub use edom_core::section::{
        face, render, Anchor, Line, Node, Rendered, Section, SectionBuffer,
    };
}

/// HTML as faced text for a read-only buffer, with targets on runs of it (Emacs's shr;
/// a caller's [`shr::Tags`] mark the elements it knows).
pub mod shr {
    pub use edom_core::shr::{
        face, opens, render, unescape, Element, Inner, Links, Mark, Rendered, Tags,
    };
}

/// The switch of the core's remote-control server, for the `remote-control` package only
/// (the package model's step 3: not on every package's [`Ed`]; the facade test
/// `only_remote_control_turns_remote_control` holds packages to it).
pub mod remote_control {
    use crate::Ed;
    use crate::WireError;

    /// Turn remote control on or off (`remote-control-mode`). On, it listens once there
    /// is a directory to listen in.
    pub fn set_on(ed: &mut Ed, on: bool) -> Result<(), WireError> {
        ed.core_mut().set_remote_control(on)
    }

    /// Whether remote control is wanted on (`remote-control-mode`).
    pub fn is_on(ed: &Ed) -> bool {
        ed.core().remote_control_on()
    }

    /// Give the remote-control principal what `capabilities` grants it at the process
    /// choke point (the rest is read where it is used).
    pub fn grants_changed(ed: &mut Ed) {
        ed.core_mut().remote_control_grants_changed()
    }
}

/// Tabulated lists (`tabulated-list-mode`, S7).
pub mod tabulated {
    pub use edom_core::tabulated::{
        Cell, Column, Entry, PrintPoint, Row, Sort, TabulatedList, NOT_TABULATED,
    };
}

/// Completion at point (S12): a package adds a completion function
/// ([`Ed::add_completion_function`], Emacs's `completion-at-point-functions`) and offers
/// candidates ([`Ed::completion_offer`]); the core's front end (company's) shows them, narrows
/// them as typing goes on, and owns their keys.
pub mod completion {
    pub use edom_core::completion::{
        Completion, CompletionCandidate, CompletionExit, CompletionReply, CompletionSession,
        CompletionTrigger, COMPLETION_IDLE_DELAY, COMPLETION_LAYER, COMPLETION_MINIMUM_PREFIX,
    };

    /// A completion function: asked for the candidates at point in a buffer.
    pub type CompleteFn = fn(
        &mut crate::Ed<'_>,
        crate::BufferId,
        CompletionTrigger,
    ) -> Result<CompletionReply, crate::WireError>;

    /// What a completion function does after one of its candidates replaced what was typed
    /// (a capf's `:exit-function`).
    pub type ExitFn = fn(&mut crate::Ed<'_>, CompletionExit);
}

/// Editing a buffer the package writes as text (wdired's shape, S9).
pub mod edit_as_text {
    pub use edom_core::edit_as_text::{EditSession, EDITING};
}

/// Where the owner's secrets are kept (the Keychain in the app): the front end's service.
pub mod secrets {
    pub use edom_core::secrets::{MemSecrets, Secrets};
}

/// Matching candidates against what is typed, and ranking them (decision 0049).
pub mod matching {
    pub use edom_core::matching::{
        component_matches, fold, rank, rank_texts, Matcher, Order, Ranked, Scored, Tier,
    };
}

/// Emacs Lisp data read without evaluating it: leniently, skipping what cannot be read
/// ([`elisp::read_forms`], for an installed package's tables), or strictly ([`elisp::read_all`],
/// for a file that is refused when damaged).
pub mod elisp {
    pub use edom_core::elisp_data::{definition, read_all, read_forms, string, unquote, Sexp};
    pub use edom_core::file_local::{file_local_variable, file_local_variables};
}

/// Small text helpers: outside text on one line, HTML and XML escapes, unique names, and
/// a value as the control Lisp writes it.
pub mod text {
    pub use edom_core::package::show as lisp_value;
    pub use edom_core::text::{escape_html, escape_xml, one_line, push_escaped_html, unique_name};
}

/// Dates from seconds since the epoch, in UTC or the local time zone ([`crate::local_time`]).
pub mod time {
    pub use edom_core::time::{
        civil_from_days, days_from_civil, local_date, utc_date, utc_date_time, utc_time,
    };
}

/// An owner's ranges replaced at once, and diagnostics (flymake's), by severity
/// ([`Ed::replace_ranges_of`], [`Ed::set_diagnostics`]).
pub mod diagnostics {
    pub use edom_core::diagnostics::{Diagnostic, RangeSpec, Severity};
    pub use edom_core::locations::{Location, Place};
}

/// Characters by their Unicode names (decision 0087).
pub mod unicode {
    pub use edom_core::unicode::{char_name, char_named, shown_name};
}

/// Languages of the syntax highlighter.
pub mod syntax {
    pub use edom_core::edom_syntax::{Face, Language, Span};
}
