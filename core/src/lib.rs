//! The edom core.
//!
//! One [`Editor`] owns everything:
//!
//! - the node [`Tree`], whose text nodes are the buffers ([`Buffer`]: a rope, point and text
//!   properties);
//! - workspaces: containers under the root, standing in a row, each holding its buffers
//!   ([`Editor::step_workspace`], [`Editor::current_workspace`]);
//! - windows: each workspace shows its buffers in a tree of splits, every window with its
//!   own point and scroll position ([`Editor::window_layout`], [`Editor::split_window`]);
//! - one [`Transaction`] log for every content change from any source, and an [`UndoTree`]
//!   per buffer over it (docs/design/decisions/undo-tree.md, UT-0003);
//! - layered keymaps and the command registry, which answer what a key does and where that is
//!   defined ([`Editor::describe_key`], [`Editor::key_bindings`]), and what can be typed next
//!   in an unfinished key sequence ([`Editor::which_key`]);
//! - files: a buffer may visit a file ([`Editor::open_file`], [`Editor::save_buffer`]), and
//!   every file access goes through one [`FileSystem`] ([`fs`]);
//! - the minibuffer: a text node that a [`Prompt`] makes current to read a string with
//!   completion ([`Editor::prompt`], [`Editor::minibuffer`]);
//! - pickers over a project's files, search results and a buffer's lines, whose candidates
//!   are found and matched on worker threads ([`Editor::find_project_file`],
//!   [`Editor::search_directory`], [`Editor::search_lines`]), and the one way to start a
//!   program ([`process`]);
//! - the undo tree drawn in a buffer
//!   ([`Editor::undo_tree_visualize`]), with file histories kept across runs
//!   ([`Editor::set_undo_history_dir`]);
//! - optionally [`evil`], vim-style modal editing built on those layers and commands
//!   ([`Editor::set_evil`]). It is off in a new editor.
//!
//! The core knows nothing about transports or windows. The Lisp host maps protocol messages
//! onto [`Editor::apply_ops`], [`Editor::query`], [`Editor::define_command`] and
//! [`Editor::bind_key`]; the shell feeds [`Editor::handle_key`] and reads buffers.

pub mod accessibility;
pub mod advice;
pub mod auto_revert;
mod auto_save;
mod batch;
pub mod blink;
pub mod blocker;
pub mod broker;
mod browse;
mod buffer;
mod caffeinate;
mod clipboard;
mod command;
mod command_keys;
pub mod completion;
pub mod edit_as_text;
mod edit_group;
mod edit_server;
mod editor;
pub mod elisp_data;
pub mod eval;
pub mod evil;
mod faces;
pub mod file_local;
mod files;
mod fill;
mod focus;
mod font;
mod frame;
pub mod fs;
pub mod function;

/// The longest a writer thread's flush is waited for outside a quit (whose steps have their
/// own, shorter bounds: spec/shell/app.md#R112).
pub(crate) const FLUSH_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(30);
pub mod compile;
pub mod diagnostics;
pub mod grants;
mod help;
mod history;
mod indent;
mod init_file;
pub mod input_method;
pub mod jobs;
pub mod jsonrpc;
mod key_repeat;
mod keymap;
pub mod kmacro;
pub mod library_approval;
pub mod line_numbers;
mod link_check;
pub mod lisp_library;
pub mod lisp_read;
mod lisp_settings;
mod lisp_text;
mod list_rows;
pub mod locations;
pub mod major_mode;
pub mod matching;
mod messages;
mod minibuffer;
mod misc_commands;
pub mod mode;
mod mode_line;
pub mod net;
pub mod package;
pub mod pdf;
mod pickers;
mod picks;
mod placement;
mod popup;
pub mod principal;
pub mod process;
mod procs;
pub mod progress;
pub use lisp_text::CASE_FOLD_SEARCH;
mod lisp_queries;
mod project;
mod props;
mod ranges;
pub mod region;
pub mod remote;
pub mod remote_control;
mod replace;
mod savehist;
mod saving;
mod search;
pub mod secrets;
/// Sections of a read-only list buffer, folded and rendered: what the version control
/// packages' views and helia's lists are drawn with.
pub mod section;
mod session;
mod settings;
mod share;
/// HTML as faced text for a read-only buffer (shr): what helia's reader draws entries with.
pub mod shr;
mod simple;
mod spell;
mod syntax;
mod system_open;
pub mod system_text;
pub mod tabulated;
mod terminal;
pub mod text;
mod theme;
mod this_file;
pub mod time;
pub mod timers;
pub mod transient;
mod tree;
mod trust;
mod txn;
pub mod undo_fit;
mod undo_history;
mod undo_limit;
mod undo_viz;
pub mod unicode;
mod web;
mod web_profile;
mod which_key;
mod window;
mod work;
mod workspace;
pub mod wrap;

pub use accessibility::AccessibleView;
pub use advice::{
    AdviceAdder, AdviceFn, AdviceHow, AdviceId, AdviceInfo, AdviceProps, LispAdvice, NativeAdvice,
};
pub use auto_revert::{
    DiskState, AUTO_REVERT_INTERVAL, AUTO_REVERT_MODE, DEFAULT_AUTO_REVERT_INTERVAL,
    GLOBAL_AUTO_REVERT_MODE, GLOBAL_AUTO_REVERT_NON_FILE_BUFFERS, SUPERSESSION_QUESTION,
};
pub use auto_save::{
    auto_save_name, auto_saved_file, AUTO_SAVE_DEFAULT, AUTO_SAVE_DIR, AUTO_SAVE_INTERVAL,
    AUTO_SAVE_TIMEOUT,
};
pub use batch::Batch;
pub use blocker::{
    BlockerList, BlockerRuleList, BlockerStatus, RuleList, RuleListEvent, RuleListState,
    BLOCKER_BUFFER, BLOCKER_ERROR, BLOCKER_MAX_AGE, DEFAULT_BLOCKER_LISTS,
};
pub use browse::{
    keyword_url, BackgroundWaker, Page, PageParser, DEFAULT_MAX_PAGE_SIZE, FETCH_TIMEOUT,
    MAX_STYLESHEETS, MAX_STYLESHEET_SIZE, NOT_A_PAGE, PAGE_ERROR,
};
pub use buffer::{Buffer, Change, Recorder, EDITED, READ_ONLY, READ_ONLY_PROP};
pub use caffeinate::{
    awake_left_text, awake_next_change, parse_awake_for, AwakeFor, Caffeinated, CAFFEINATE_PROGRAM,
};
pub use clipboard::{ClipboardWrite, KillEntry};
pub use command::{
    Command, CommandSpec, Handler, HandlerKind, Invocation, NativeFn, RemoteInvocation,
};
pub use command_keys::NOTHING_SELECTED;
pub use edit_server::{
    edit_server_token_file, forward_to_running, forward_to_running_within, read_edit_server_token,
    write_zsh_shim, Forwarded, TerminalEditor, EDIT_CLIENT_LAYER, EDIT_CLIENT_LIMIT,
    EDIT_CLIENT_NORMAL_LAYER, EDIT_REQUEST_LIMIT, EDIT_SERVER_ERROR, EDIT_SERVER_TOKEN,
    FORWARD_TIMEOUT, ZSH_SHIM,
};
pub use editor::{
    buffer_layer, Editor, KeyDescription, KeyOutcome, RenderedForm, Requests, DEFAULT_LAYER,
    GLOBAL_LAYER, MESSAGE_LIMIT, QUESTION_DELAY, TYPED_AHEAD, UNIVERSAL_ARGUMENT_LAYER,
};
pub use edom_protocol::{
    error_kind, AdviceKind, BufferId, ChangeKind, Effect, ElementMatch, InvokeId, Key, KeyChord,
    KeySeq, Modifiers, NamedKey, NodeRef, Op, Query, Sexp, SourceLoc, TreeEdit, TxnSource,
    TxnSummary, Value, WireError,
};
/// Syntax highlighting: languages, faces, trees ([`Editor::set_buffer_language`]).
pub use edom_syntax;
/// Mark the descriptors this process inherited close-on-exec (a runtime's spawn).
#[cfg(unix)]
pub use edom_terminal::close_inherited_on_exec;
/// The real user id of this process (the init file's and helia's sockets' owner check).
pub use edom_terminal::current_uid;
/// The daemon of terminal sessions (TERM-0026): its directory, its client, its server.
pub use edom_terminal::ptyd;
/// A local date and time (the C library's time zone), as dired's listing writes
/// modification times.
pub use edom_terminal::{local_time, LocalTime};
/// The terminal grid types a renderer reads ([`Editor::terminal_grid`]).
pub use edom_terminal::{
    Colors as TerminalColors, CursorStyle as TerminalCursorStyle, Grid as TerminalGrid,
    GridCell as TerminalCell, GridCursor as TerminalCursor, GridRow as TerminalRow,
    Modes as TerminalModes, MouseFormat as TerminalMouseFormat,
    MouseTracking as TerminalMouseTracking,
};
pub use evil::{EvilState, Selection};
pub use faces::{
    core_faces, tint, FaceColor, FaceInfo, FaceSpec, FaceTable, ResolvedFace, FACES_BUFFER,
    TINT_CONTRAST,
};
pub use files::{
    LineEnding, PathCompletion, SystemQuit, TextSnapshot, DEFAULT_MAX_FILE_SIZE, FILE_ERROR,
    NO_FILE, SYNC_DIR_ENTRIES, XREF_ERROR,
};
pub use fill::DEFAULT_FILL_COLUMN;
pub use focus::{
    role_layer, LINK_LAYER, NODE_PRECEDENCE, PAGE_EMACS_LAYER, PAGE_LAYER, PAGE_NORMAL_LAYER,
};
pub use font::{
    parse_weight, text_scale_factor, FontSetting, DEFAULT_FONT_POINTS, MAX_TEXT_SCALE,
    TEXT_SCALE_STEP,
};
pub use frame::{FrameId, ScreenRect, FRAME_CASCADE, FRAME_ERROR};
pub use fs::{FileSystem, FsError, FsErrorKind, MemFs, RealFs};
pub use function::{Callers, Function, FunctionCall, FunctionInfo, FunctionOwner, FunctionSpec};
pub use grants::{ArgPattern, Grant, GrantKind, Grants, ProgramGrant, UNKNOWN_PACKAGE};
pub use help::{
    HelpLink, HelpText, HELP_BUFFER, HELP_MODE_EMACS_LAYER, HELP_MODE_LAYER,
    HELP_MODE_NORMAL_LAYER, SETTINGS_BUFFER, SETTINGS_EMACS_LAYER, SETTINGS_LAYER,
    SETTINGS_NORMAL_LAYER,
};
pub use history::{
    frecency, HistoryEntry, HISTORY_ERROR, HISTORY_FILE_LIMIT, HISTORY_MAX, HISTORY_PICKER_LAYER,
    HISTORY_VERSION, URL_PROMPT_LIMIT,
};
pub use indent::typst_line_indents;
pub use init_file::{
    check_init_file, find_owner_init, prepare_init_cache, sha256_hex, OwnerInit, FALLBACK_INIT_DIR,
    INIT_FILE_NAME, OWNER_CONFIG_DIR,
};
pub use input_method::{
    InputMethod, InputMethodDef, InputTable, Lookup as InputLookup, INPUT_METHOD_LAYER,
    INPUT_METHOD_OWNER, INPUT_METHOD_POPUP, INPUT_PENDING_FACE, TOGGLE_INPUT_METHOD,
};
pub use key_repeat::{KeyRepeat, RepeatContext, DEFAULT_KEY_REPEAT, MIN_KEY_REPEAT_INTERVAL};
pub use keymap::{
    BindingTarget, KeyBinding, KeyTarget, LayerInfo, BUFFER_PRECEDENCE, GLOBAL_PRECEDENCE,
    OVERRIDE_PRECEDENCE,
};
pub use line_numbers::{LineNumberType, LineNumbers};
pub use lisp_queries::{ELEMENTS_MAX, ELEMENTS_VISIT_MAX};
pub use lisp_read::{LispRead, QUIT};
pub use lisp_settings::{parse_setting_kind, LispSettingDef};
pub use list_rows::{RowLimit, DEFAULT_LIST_ROWS, MIN_LIST_ROWS};
pub use major_mode::{MajorMode, MajorModeInfo};
pub use messages::{MESSAGES_BUFFER, MESSAGE_LOG_MAX};
pub use minibuffer::{
    AfterPrompt, AnnotationRequest, Candidate, Category, CompletionSource, CompletionsSort,
    Minibuffer, Progress, Prompt, PromptAction, PromptFn, BAD_INPUT, COMPLETIONS_SORT,
    MINIBUFFER_ACTIVE, MINIBUFFER_EMACS_LAYER, MINIBUFFER_LAYER, MINIBUFFER_NAME,
    MINIBUFFER_NORMAL_LAYER, MINIBUFFER_PRECEDENCE, NO_MINIBUFFER,
};
pub use mode::{Mode, ModeInfo};
pub use mode_line::{
    ModeLineJob, ModeLineSegment, SegmentFn, SegmentPlace, SegmentText, ShownSegment,
};
pub use net::{
    host_within, secure_or_loopback, Answer, Exchange, Fetcher, MemNet, NetError, NetErrorKind,
    RealNet, Request, Response,
};
pub use package::use_package::{
    declaration_of, elisp_builtin, DEFAULT_FETCH_TIMEOUT, FETCH_TIMEOUT as PACKAGE_FETCH_TIMEOUT,
    OVERRIDE_GLOBAL_LAYER, PACKAGE_RECIPES, USE_PACKAGE_ERROR,
};
pub use package::{
    event, service, After, Bind, BindTarget, Declaration, DeclaredGrant, Event, EventInfo, Feature,
    FetchedInfo, LazyCall, LispHook, LispHookCall, LispManifest, Manifest, NativePackage,
    PackageInfo, PackageKind, PackageLoad, Service, SettingKind, SettingSpec, PACKAGES_BUFFER,
    PACKAGE_API_VERSION, PACKAGE_ERROR,
};
pub use pdf::{
    PdfArrival, PdfArrivalOutcome, PdfCommand, PdfEvent, PdfInfo, PdfLink, PdfLinkTarget,
    PdfOutlineItem, PdfPageText, PdfPos, PdfRange, PdfRect, PdfReveal, PdfSource, PdfStyle,
    PdfViewport, PDF_EMACS_LAYER, PDF_LAYER, PDF_NORMAL_LAYER, PDF_VISUAL_LAYER,
};
pub use pickers::outline::Language;
pub use pickers::{
    ExportedPlace, FilePlace, EXPORT_ENTRY_PROP, EXPORT_LAYER, EXPORT_NORMAL_LAYER, NO_DEFINITIONS,
    PICKER_LIMIT, PREVIEW_MAX_FILE_SIZE, PROJECTS_MAX, PROJECT_MARKERS, PROJECT_VCS,
    RECENT_FILES_MAX, RIPGREP, SEARCH_DEBOUNCE, SEARCH_LIMIT, SEARCH_MIN_INPUT,
};
pub use picks::PickOrder;
pub use placement::Placement;
pub use popup::{Popup, PopupKind, PopupRow};
pub use process::{
    apply_env, Child, EnvChanges, ProcessAccess, ProjectEnv, ProjectEnvStatus, PROJECT_ENV_WAIT,
};
pub use process::{
    Exit, FakeRun, MemProcesses, ProcessCommand, ProcessError, ProcessErrorKind, ProcessHandle,
    ProcessRunner, RealProcesses,
};
pub use process::{FakePipeReply, FakePiped, PipedChild, Principal, ProcessPolicy, ProcessRequest};
pub use process::{FakeReply, FakeTerminal, ProcessSignal, PtyChild, PtyHandle, TerminalSize};
pub use procs::{process_error, ProcessEvent, ProcessId, ProcessStream, PROCESS_OUTPUT_HELD};
pub use project::{is_block_element, Position, Projection, Segment};
pub use props::{PropFragment, PropSpan};
pub use ranges::{char_pos, line_pos, JournalEdit, JournalTake, LinePos, RangeId, TextRange};
pub use remote::{
    file_local_name, file_remote_p, printed_path, ConnectSpec, ConnectionState, FileName, Hop,
    HopIdentity, Identity, LocalName, NameError, Opened, RemoteBufferState, RemoteName, ResolveFn,
    TransportFn, AUTO_REVERT_REMOTE_FILES, HOPS_MAX, REMOTE_CONNECTIONS_BUFFER,
    TRAMP_DEFAULT_METHOD,
};
pub use remote_control::{
    default_remote_control_dir, remote_control_call, remote_control_send, remote_json, Capability,
    RemoteJson, RemoteRan, RemoteWork, REMOTE_CONTROL, REMOTE_CONTROL_API, REMOTE_CONTROL_LOG,
    REMOTE_CONTROL_SOCKET, REMOTE_CONTROL_TOKEN,
};
/// The rope type behind [`Buffer::rope`].
pub use ropey;
pub use search::{SearchStatus, SEARCH_COUNT_MAX, SEARCH_COUNT_TEXT_MAX, SEARCH_FAILED};
pub use secrets::{MemSecrets, Secrets};
pub use session::{
    scrub_kept_sessions, SavedBuffer, SavedContent, SavedFrame, SavedLayout, SavedMark, SavedModes,
    SavedSession, SavedWindow, SavedWorkspace, SessionError, SessionLoad, SESSION_FILE_LIMIT,
    SESSION_TEXT_LIMIT, SESSION_VERSION,
};
pub use settings::{ApplyFn, FromSetting, SettingDefiner, SettingInfo, SettingOrigin};
pub use share::{
    share_file_name, ShareItem, ShareOutcome, ShareRequest, ShareService, SHARE_ERROR,
};
pub use spell::SpellChecker;
pub use syntax::SYNTAX_BUDGET;
pub use system_open::{SystemOpen, SYSTEM_OPEN_BURST, SYSTEM_OPEN_WINDOW};
pub use system_text::{SystemTextOutcome, SYSTEM_PREEDIT_LABEL, SYSTEM_TEXT_REFUSED};
pub use terminal::{
    dark_terminal_colors, default_terminal_colors, LinkState, PtydConfig, TerminalClose,
    TerminalLink, TerminalStats, TerminalView, FOREGROUND_WAIT, TERMINAL_BUFFER,
    TERMINAL_EMACS_LAYER, TERMINAL_ERROR, TERMINAL_ESCAPE_PROGRAMS, TERMINAL_INSERT_LAYER,
    TERMINAL_LAYER, TERMINAL_NORMAL_LAYER, TERMINAL_PASS_KEY, TERMINAL_PRECEDENCE,
    TERMINAL_SCROLLBACK_LINES, TERMINAL_TERM, TERMINAL_VISUAL_LAYER,
};
pub use theme::{
    blend, builtin_theme, builtin_themes, contrast, dim_on, is_dark, luminance, parse_color,
    Appearance, FaceStyle, Palette, SavedTheme, ThemeChoice, ThemeError, ThemeSpec, Underline,
    COLOR_NAMES, DARK_TERMINAL, DEFAULT_DARK_THEME, DEFAULT_LIGHT_THEME, DEFAULT_THEME_CYCLE,
    FACES, LIGHT_TERMINAL,
};
pub use tree::{
    Authority, ElementData, Fragment, Node, NodeId, NodeIds, NodeKind, NodeSpec, Removed, Role,
    Tree, TreeChange, CANNOT_REMOVE, DOCUMENT, NOT_AN_ELEMENT, NOT_A_CONTAINER, UNKNOWN_NODE,
};
pub use trust::{canonical, Trust, NOT_TRUSTED, TRUSTED_CODE_PACKAGES};
pub use txn::{Transaction, TxnId, TxnKind, UndoNodeId, UndoTree};
pub use undo_viz::{
    NOT_UNDO_TREE, UNDO_TREE_BUFFER, UNDO_TREE_EMACS_LAYER, UNDO_TREE_LAYER, UNDO_TREE_NORMAL_LAYER,
};
pub use unicode::nfc;
/// The URL type of [`net::Request`] and [`net::Response`].
pub use url::Url;
pub use web::PageSecurity;
pub use web::{remove_download_dir, PdfArrived, WebDownload};
pub use web::{
    FileSeal, MirrorStats, WebAnswer, WebCommand, WebEdit, WebEvent, WebExtensionCommand,
    WebExtensionEvent, WebExtensionFound, WebExtensionGrants, WebExtensionManifest,
    WebExtensionQuestion, WebExtensionStatus, WebExtensionTabAction, WebHint, WebPhase,
    WebQuestion, EXTENSION_SCHEME, MIRROR_MAX_DEPTH, MIRROR_MAX_MESSAGE, MIRROR_MAX_NODES,
    USER_SCRIPT, WEB_DO_ATTR, WEB_EMACS_LAYER, WEB_EXTENSION_POPUP_LAYER, WEB_HINT_LAYER,
    WEB_ID_ATTR, WEB_INSERT_LAYER, WEB_LAYER, WEB_NORMAL_LAYER, WEB_PASSTHROUGH_LAYER,
    WEB_PASS_KEY, WEB_PRECEDENCE, WEB_VISUAL_LAYER, WEB_ZOOM_MAX, WEB_ZOOM_MIN,
};
pub use web::{FIELD_EDIT_LAYER, FIELD_EDIT_NORMAL_LAYER};
pub use web_profile::{
    web_profile_script, WebSiteData, DEFAULT_PROFILE, PRIVATE_PROFILE, SITE_DATA_BUFFER,
    WEB_PROFILES,
};
pub use which_key::{
    WhichKey, WhichKeyEntry, WhichKeySettings, WhichKeyStatus, WhichKeyTarget, WhichKeyTrigger,
    DEFAULT_IDLE_DELAY_MS, DEFAULT_PREFIX_LABEL, WHICH_KEY_MODE, WHICH_KEY_SHOW,
};
pub use window::{
    Axis, Direction, DisplayAction, DisplaySize, Rect, Reuse, WindowId, WindowLayout,
    WindowModeLine, WindowView, WINDOW_ERROR,
};
pub use work::{take_work, Work};
pub use workspace::{WorkspacePreview, WORKSPACE_ERROR};

/// The source location of the calling Rust code, for native command definitions.
#[macro_export]
macro_rules! here {
    () => {
        $crate::SourceLoc {
            file: file!().to_owned(),
            line: line!(),
        }
    };
}
