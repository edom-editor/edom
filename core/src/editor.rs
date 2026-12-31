//! The editor: the node tree, commands, key dispatch, the transaction log and undo.

use std::collections::HashMap;
use std::sync::Arc;

use crate::files::FileInfo;

use edom_protocol::{
    error_kind, BufferId, ChangeKind, Effect, InvokeId, Key, KeyChord, KeySeq, Op, Query,
    TxnSource, TxnSummary, Value, WireError,
};

use crate::browse::Browser;
use crate::buffer::{wire_pos, Buffer, Change, Recorder};
use crate::command::{
    Command, CommandSpec, DefinedCommand, Handler, HandlerKind, Invocation, RemoteInvocation,
};
use crate::evil::Evil;
use crate::focus::{ExplicitFocus, Projections};
use crate::here;
use crate::keymap::{
    BindingTarget, KeyBinding, KeyTarget, Keymaps, LayerInfo, Lookup, BUFFER_PRECEDENCE,
    ENABLED_DEPTH, GLOBAL_PRECEDENCE, OVERRIDE_PRECEDENCE,
};
use crate::minibuffer::{
    AfterPrompt, MinibufferState, PromptAction, EXIT_MINIBUFFER, MINIBUFFER_ACTIVE,
};
use crate::principal::RequestKind;
use crate::project::Projection;
use crate::search::SearchState;
use crate::tree::{
    Authority, ElementData, Fragment, Node, NodeId, NodeIds, NodeKind, NodeSpec, Removed, Tree,
    CANNOT_REMOVE, NOT_A_CONTAINER, UNKNOWN_NODE,
};
use crate::txn::{Group, Transaction, TxnId, TxnKind, UndoNodeId, UndoTree};
use crate::which_key::{WhichKeyState, HELP_LAYER, WHICH_KEY_SHOW};
use crate::window::WindowState;
use crate::workspace::{UndoScope, Workspace};

/// The predefined keymap layer that `bind-key` targets by default.
pub const GLOBAL_LAYER: &str = "global";
/// The pseudo-layer reported for keys that fall through to `self-insert-command`.
pub const DEFAULT_LAYER: &str = "default";
/// The layer that is active while a prefix argument is being typed. It binds the digits and `-`.
pub const UNIVERSAL_ARGUMENT_LAYER: &str = "universal-argument";

const SELF_INSERT: &str = "self-insert-command";
/// With amalgamation on, at most this many typed characters share one undo step (as in Emacs).
const AMALGAM_LIMIT: u32 = 20;

/// The rank [`Editor::layer_rank`] gives an enabled layer that no major mode of the buffer
/// brings: further out than any node, and before the major modes' layers.
const ENABLED_LAYER_DEPTH: usize = ENABLED_DEPTH / 2;
/// The rank of the buffer's major mode's own layers; a parent's are one more, and so on.
const MODE_LAYER_DEPTH: usize = ENABLED_LAYER_DEPTH + 1;

/// The name of the keymap layer that belongs to one buffer (`"buffer:<id>"`). It is created
/// with the buffer and is active only there.
pub fn buffer_layer(buffer: BufferId) -> String {
    format!("buffer:{buffer}")
}

/// How long keys are ignored once a question only the owner answers appears, in a window
/// he sees ([`Editor::set_question_delay`], SEC-0086).
pub const QUESTION_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// What [`KeyOutcome::Ran`] names for a key ignored because a question had just appeared.
pub const TYPED_AHEAD: &str = "ignore";

/// The most keys that may be pending, a prefix typed so far (spec/input/keymaps.md#R78):
/// as many as a binding may have.
pub const PENDING_MAX: usize = edom_protocol::KEY_SEQ_MAX;

/// Result of feeding one key chord to the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The keys so far are a prefix of a binding; waiting for more.
    Pending,
    /// The sequence is bound to nothing.
    Unbound(KeySeq),
    /// A native command ran to completion.
    Ran { command: String },
    /// A native command failed; the error is also in [`Editor::message`].
    Failed { command: String, error: WireError },
    /// The sequence is bound to a Lisp command. The caller dispatches it.
    Remote(RemoteInvocation),
}

/// The answer to "what does this key do here and where is it defined?"
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyDescription {
    pub key: KeySeq,
    /// The keymap layer the binding was found in.
    pub layer: String,
    /// The layer as it is named to the user: Emacs's name of its keymap (decision 0136).
    pub keymap: String,
    /// What runs: the command bound, or what a layer remaps it to.
    pub command: String,
    /// The command the key is bound to and the layer that remaps it, when it is remapped
    /// (`[remap kill-line]`, decision 0100).
    pub remapped_from: Option<(String, String)>,
    /// `None` when the key is bound to a command that has not been defined.
    pub spec: Option<CommandSpec>,
    /// The Lisp package that defined the command, as the host saw it; `None` for a native
    /// command.
    pub package: Option<String>,
}

impl std::fmt::Display for KeyDescription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.spec {
            Some(spec) => {
                let remapped = match &self.remapped_from {
                    Some((from, by)) => format!(" (remapped from {from} by {by})"),
                    None => String::new(),
                };
                write!(
                    f,
                    "{} runs the command {} (effect: {}), bound in {}{remapped}, {}",
                    self.key,
                    self.command,
                    spec.effect,
                    self.keymap,
                    crate::command::defined_where(spec, self.package.as_deref())
                )
            }
            None => write!(
                f,
                "{} is bound to {} in {}, but that command is not defined",
                self.key, self.command, self.keymap
            ),
        }
    }
}

/// The most commands the Lisp defines, all its packages together
/// (spec/input/commands.md#R95).
pub const LISP_COMMANDS_MAX: usize = 65536;

/// The longest docstring a Lisp command keeps, in bytes (spec/input/commands.md#R93).
pub const LISP_DOC_MAX: usize = 64 * 1024;

/// A name from Lisp draws as itself: 1 to 200 visible characters without spaces, not
/// mixing Latin letters with look-alikes (spec/input/commands.md#R92). Commands' and
/// functions' names alike.
pub(crate) fn check_lisp_name(name: &str) -> Result<(), WireError> {
    let chars = name.chars().count();
    if chars == 0
        || chars > 200
        || name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || crate::unicode::hides_text(c))
    {
        return Err(WireError::new(
            crate::minibuffer::BAD_INPUT,
            "a command's name is 1 to 200 visible characters, without spaces",
        ));
    }
    // Nor does it draw as another: `sаve-buffer` with a Cyrillic `а` (R92).
    if crate::unicode::confusable_name(name) {
        return Err(WireError::new(
            crate::minibuffer::BAD_INPUT,
            "a command's name may not mix Latin letters with look-alikes from other scripts",
        ));
    }
    Ok(())
}

/// At most 64 KiB of docstring from Lisp, cut at a character (spec/input/commands.md#R93).
pub(crate) fn cut_lisp_doc(doc: &mut String) {
    if doc.len() > LISP_DOC_MAX {
        let mut end = LISP_DOC_MAX;
        while !doc.is_char_boundary(end) {
            end -= 1;
        }
        doc.truncate(end);
    }
}

/// The refusal of a guarded principal's definition of a command or mode another principal
/// defined (spec/input/commands.md#R94, spec/lisp/control-library.md#R119).
pub(crate) fn redefinition_refused(principal: &str, name: &str, of: &str) -> WireError {
    WireError::new(
        crate::remote_control::error::NOT_ALLOWED,
        format!(
            "{} may not redefine {}, which {} defined",
            crate::unicode::shown_name(principal, 200),
            crate::unicode::shown_name(name, 200),
            crate::unicode::shown_name(of, 200)
        ),
    )
}

/// Keys waiting for a prefix keymap a package brings ([`Editor::keymap_wait`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeymapWait {
    /// The layer the key is bound to.
    pub(crate) layer: String,
    /// The package loading, which brings it.
    pub(crate) package: String,
    /// The principal whose keys wait: a guarded one's (remote control's `keys`) are not
    /// read again once the keymap comes; the owner's are, as his read again (R49, R81).
    pub(crate) principal: crate::principal::Principal,
    /// The chain the keys were served in: keys served for another principal's request
    /// are not read again either, since a replay would run outside that chain (R88).
    pub(crate) chain: Vec<String>,
}

/// A prefix argument being typed.
#[derive(Debug, Clone, Copy, Default)]
struct PrefixArg {
    /// How many times `C-u` was pressed.
    universal: u32,
    negative: bool,
    digits: Option<i64>,
}

impl PrefixArg {
    fn value(self) -> i64 {
        let magnitude = match self.digits {
            Some(n) => n,
            None if self.negative => 1,
            None => 4i64.saturating_pow(self.universal),
        };
        if self.negative {
            -magnitude
        } else {
            magnitude
        }
    }
}

/// State a command asks to keep for the next command. Everything not asked for is reset.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Keep {
    pub(crate) prefix: bool,
    pub(crate) goal_column: bool,
    pub(crate) kill: bool,
    /// The command yanked (`yank`, `yank-pop`): the next `yank-pop` replaces what it put in.
    pub(crate) yank: bool,
}

/// What commands have asked the host application to do. The shell takes these with
/// [`Editor::take_requests`] after each key. They do not pile up in a host that never takes
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Requests {
    /// A command asked to quit the application.
    pub quit: bool,
    /// The quit is a restart: start edom again once this one has gone (`restart-edom`).
    pub restart: bool,
    /// Take the focused frame into the system's full screen, or out of it
    /// (`toggle-frame-fullscreen`, windows R88).
    pub fullscreen: bool,
}

/// How a key sequence resolves, with the names owned.
pub(crate) enum Resolved {
    Command {
        command: String,
        layer: String,
        /// The pending operator the sequence was resolved after (`d` in `d w`), if any.
        operator: Option<&'static str>,
    },
    Prefix,
    Unbound,
}

/// The rendered form of a document, complete and not yet in the tree: its nodes with the
/// ids they will have, their text projection, and that projection's text as the rope the
/// buffer's leaf will hold. Building one is where the cost of showing a large page is; it
/// touches no editor state, so it is done on whatever thread has the content
/// ([`RenderedForm::build`]), and [`Editor::attach_rendered`] is left with moving pointers.
#[derive(Debug)]
pub struct RenderedForm {
    pub(crate) fragment: Fragment,
    pub(crate) projection: Projection,
    pub(crate) text: ropey::Rope,
}

impl RenderedForm {
    /// Build the nodes `content` describes with ids from `ids` (the editor's tree's,
    /// [`Tree::ids`]) at authority `authority`, and project them.
    pub fn build(ids: &NodeIds, content: NodeSpec, authority: Authority) -> RenderedForm {
        let fragment = Fragment::build(ids, content, authority);
        let projection = Projection::of_fragment(&fragment);
        let text = ropey::Rope::from_str(projection.text());
        RenderedForm {
            fragment,
            projection,
            text,
        }
    }

    /// The nodes.
    pub fn fragment(&self) -> &Fragment {
        &self.fragment
    }

    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.fragment.len()
    }

    /// Never true: there is at least the top node.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The text projection of the nodes: what the buffer's text will be.
    pub fn projection(&self) -> &Projection {
        &self.projection
    }

    pub(crate) fn into_fragment(self) -> Fragment {
        self.fragment
    }
}

pub struct Editor {
    pub(crate) tree: Tree,
    /// Text projections kept between calls; those of rendered documents are kept current.
    pub(crate) projections: Projections,
    /// A focus a command set, which holds until point moves.
    pub(crate) explicit_focus: Option<ExplicitFocus>,
    pub(crate) current: BufferId,
    pub(crate) commands: HashMap<String, DefinedCommand>,
    /// The commands that evaluate code given to them ([`Editor::command_evaluates`]).
    pub(crate) evaluators: std::collections::HashSet<String>,
    /// The names of the owner's, edom's and native packages' commands that were removed,
    /// with the name of whoever defined each (`edom` for the core's and native ones): no
    /// guarded package takes one, since keys and the core may still name it
    /// (spec/input/commands.md#R99).
    pub(crate) freed_names: HashMap<String, String>,
    /// The principal of the request being served now ([`Editor::principal`], SEC-0171):
    /// set by the entry that serves it, from the request or the work item, and
    /// [`Principal::EDOM`](crate::principal::Principal::EDOM) between requests.
    pub(crate) acting: crate::principal::Principal,
    /// The other principals of the chain the acting one runs in, each held to what it may
    /// do too ([`Editor::with_chain`], spec/security/principals.md#R62).
    pub(crate) acting_chain: Vec<String>,
    /// Files are read without following a link in their last component: a path checked
    /// for another principal is read as checked (spec/security/principals.md#R67).
    pub(crate) read_no_follow: bool,
    /// The class of the Lisp command whose `run-command` runs now: what a command run
    /// inside the one it asked for may be (an ex command line's `:w` is `external`).
    acting_class: Option<Effect>,
    /// The owner's Lisp packages, once the host said ([`Editor::set_owner_packages`]).
    pub(crate) owner_packages: Option<std::collections::HashSet<String>>,
    /// A host over a fake peer said every package is the owner's
    /// ([`Editor::set_every_package_owner_for_tests`]); never set otherwise.
    pub(crate) every_package_owner: bool,
    /// Commands besides [`crate::principal::EDITS_ONLY`] that only edit the buffer.
    pub(crate) edits_only: std::collections::HashSet<String>,
    /// `reload-init` ran and the session has not taken the request yet.
    reload_init_requested: bool,
    pub(crate) keymaps: Keymaps,
    /// The fallback command's name, shared so key dispatch does not allocate it.
    self_insert: Arc<str>,
    pub(crate) pending: Vec<KeyChord>,
    /// Whose keys `pending` holds: `None` for the owner's.
    pending_principal: Option<crate::principal::Principal>,
    /// Work edom runs by itself later is running (a lazy call, keys read again): not a
    /// command the owner chose ([`Editor::set_running_deferred`]).
    pub(crate) running_deferred: bool,
    /// The keys typed went to a prefix keymap a package brings, which is loading: the
    /// keys typed meanwhile wait in `pending` and are read again once it has loaded
    /// (decision 0100).
    pub(crate) keymap_wait: Option<KeymapWait>,
    /// Keys to read again ([`Editor::take_replay_keys`]).
    replay_keys: Vec<(KeyChord, crate::principal::Principal)>,
    /// Keyboard macros: the one being recorded, the last, the ring, evil's registers and
    /// the playbacks ([`crate::kmacro`]).
    pub(crate) kmacro: crate::kmacro::Kmacro,
    pub(crate) describing: bool,
    /// `describe-key-briefly`: the key read is said in one line.
    pub(crate) describing_briefly: bool,
    /// `*Help*` and `*Settings*` ([`crate::help`]).
    pub(crate) help: crate::help::HelpState,
    /// The theme chosen and the system's appearance ([`crate::theme`]).
    pub(crate) theme: crate::theme::ThemeSetting,
    /// The faces defined, and their table for the current theme ([`crate::faces`]).
    pub(crate) faces: crate::faces::Faces,
    pub(crate) fonts: crate::font::Fonts,
    message: Option<String>,
    /// Every message of the echo area, for `*Messages*` (decision 0026).
    pub(crate) messages: crate::messages::MessageLog,

    /// Every transaction on any buffer, in the order applied.
    pub(crate) log: Vec<Transaction>,
    /// For each edit in the log, the `content_state` its buffer had before it. Undoing the
    /// edit puts that back.
    pub(crate) state_before: Vec<Option<TxnId>>,
    pub(crate) history: UndoTree,
    next_group: u64,
    /// Set while a native command runs, so all its edits form one undo step.
    pub(crate) active_group: Option<Group>,
    /// While set, every native command records into this group instead of a fresh one, so a
    /// run of commands is one undo step. Evil holds a group for a visit to insert state.
    pub(crate) held_group: Option<Group>,
    /// Nesting depth of native commands (a command may run another).
    pub(crate) depth: u32,
    /// The native commands running now, innermost last: whose package a job they start is
    /// ([`crate::jobs`]).
    pub(crate) native_running: Vec<String>,
    /// For each native command running, innermost last: how many text edits the commands
    /// it ran logged, which are theirs to answer for, not its own.
    effect_frames: Vec<usize>,
    /// Native commands that logged a text edit their class does not allow
    /// ([`Editor::effect_violations`]).
    effect_violations: Vec<String>,
    /// The jobs reporting progress ([`crate::progress`]).
    pub(crate) progress: crate::progress::Reporters,
    /// The Lisp's timers (decision 0139).
    pub(crate) timers: crate::timers::Timers,
    /// The Lisp's overlays (decision 0139).
    pub(crate) lisp_overlays: crate::lisp_text::LispOverlays,
    /// The runs and location lists of the Lisp's library (decision 0191).
    pub(crate) lisp_library: crate::lisp_library::LispLibrary,
    /// The Lisp's searches' compiled regexps, the latest used kept (decision 0155).
    pub(crate) lisp_regexps: crate::lisp_text::RegexCache,
    /// The thread that writes saves, in the owner's run (FILES-0020).
    pub(crate) saves: Option<crate::saving::SaveWriter>,
    amalgamate: bool,
    /// Whether the last undo or redo was refused for a step that no longer fits
    /// ([`Editor::undo_refused`]).
    pub(crate) undo_refused: bool,
    /// Why the last undo, redo or undo-goto was refused to the principal running it: a step
    /// would change a buffer that takes only the owner's edits (spec/input/commands.md#R97).
    /// Taken by the commands ([`Editor::undo_denial`]).
    pub(crate) undo_denied: Option<WireError>,
    /// The undo group of the current run of typed characters and its length.
    pub(crate) amalgam: Option<(Group, u32)>,

    prefix: Option<PrefixArg>,
    prefix_layer_on: bool,
    pub(crate) keep: Keep,
    pub(crate) goal_column: Option<usize>,
    pub(crate) kill_ring: Vec<String>,
    /// How the kill ring's entries came there, and what the clipboard was told (P-09).
    pub(crate) kills: crate::clipboard::Kills,
    pub(crate) last_was_kill: bool,
    /// Who made the newest kill (`None`: the owner): a kill joins only one of its own
    /// principal's (spec/security/principals.md#R33).
    pub(crate) last_kill_by: Option<String>,
    /// What the last command yanked and where, while the command after it may `yank-pop`.
    pub(crate) last_yank: Option<crate::clipboard::LastYank>,

    pub(crate) track_changes: bool,
    pub(crate) summaries: Vec<TxnSummary>,
    /// A command asked for background work to be cancelled ([`Editor::take_cancel`]).
    cancel: bool,

    requests: Requests,
    /// The frames (OS windows) and the one that has the keyboard.
    pub(crate) frames: crate::frame::Frames,
    /// What a session needs remembered.
    pub(crate) session: crate::session::SessionState,
    /// Window state that belongs to no workspace.
    pub(crate) windows: WindowState,
    pub(crate) evil: Evil,
    /// Every buffer's mark and the region's state between commands (decision 0141).
    pub(crate) regions: crate::region::Regions,
    /// A command reading the next key: a character, a query-replace answer.
    pub(crate) readers: crate::simple::Readers,
    /// Native commands a Lisp command of the same name replaced (`upcase-word` defined in
    /// an init file): they come back when the Lisp forgets its commands.
    shadowed_natives: HashMap<String, DefinedCommand>,
    /// The export registry's functions (decision 0184).
    pub(crate) functions: crate::function::Functions,
    /// The value the last native command that ran to its end returned (model R9): what a
    /// `run-command` of it answers.
    last_value: Value,
    pub(crate) minibuffer: MinibufferState,
    /// Which-key's settings and the generation of the key sequence in progress.
    pub(crate) which_key: WhichKeyState,
    /// Whether the cursor blinks (`blink-cursor-mode`).
    pub(crate) blink: crate::blink::BlinkState,

    /// Pages: what is shown where, what is being fetched, and the one way to the network.
    pub(crate) browser: Browser,
    /// The last search.
    pub(crate) search: SearchState,
    /// The capability broker: files, the network, programs, secrets, trust and grants
    /// ([`crate::broker`]).
    pub(crate) broker: crate::broker::Broker,
    /// The file each visiting buffer visits.
    pub(crate) visits: HashMap<BufferId, FileInfo>,
    pub(crate) max_file_size: u64,

    /// What the mode line keeps between frames.
    pub(crate) mode_line: crate::mode_line::ModeLineState,
    /// The workspaces in creation order. Never empty.
    pub(crate) workspaces: Vec<Workspace>,
    /// The current workspace: the id of its container node.
    pub(crate) workspace: NodeId,
    /// The workspaces that have been current, most recent first.
    pub(crate) recent_workspaces: Vec<NodeId>,
    /// Whose undo history `history` is.
    pub(crate) history_scope: UndoScope,
    /// The undo histories of the other scopes.
    pub(crate) parked: HashMap<UndoScope, UndoTree>,
    /// The undo group the next outermost native command records into, instead of a group
    /// of its own: a command a Lisp invocation runs joins that invocation's undo step
    /// ([`Editor::run_command_for_invoke`]).
    pub(crate) forced_group: Option<Group>,
    /// The Lisp command whose `run-command` runs now, for [`Editor::foreign_lisp_caller`].
    invoke_caller: Option<String>,
    /// The Lisp command a native command asked to run once it has returned, with its
    /// arguments ([`Editor::then_run_lisp`]).
    then_lisp: Option<(String, Vec<Value>)>,
    /// The ad and tracker blocker of web pages.
    pub(crate) blocker: crate::blocker::Blocker,
    /// The pickers: the open one's background work, known projects, recent files, and the
    /// one way to start a program.
    pub(crate) pickers: crate::pickers::Pickers,
    /// The terminal buffers and their sessions.
    pub(crate) terminals: crate::terminal::Terminals,
    /// The editor server for `edom-edit` ([`crate::edit_server`]).
    pub(crate) edit_server: crate::edit_server::EditServer,
    /// Remote control for tools outside edom ([`crate::remote_control`]).
    pub(crate) remote_control: crate::remote_control::RemoteControl,
    /// Remote files: the connections to hosts, the remote buffers ([`crate::remote`]).
    pub(crate) remote: crate::remote::RemoteState,
    /// What other applications asked to open ([`crate::system_open`]).
    pub(crate) system_open: crate::system_open::SystemOpenState,
    /// Long-running children written to and read from ([`crate::procs`]).
    pub(crate) procs: crate::procs::Procs,
    /// The last [`crate::ranges::RangeId`] given out.
    pub(crate) next_range: u64,
    /// Bumped whenever any buffer's ranges change, for the renderer's fingerprint: ranges
    /// change no revision of the buffer (spec/engine/rendering.md#R87).
    pub(crate) ranges_generation: u64,
    /// Where `M-,` (xref-go-back) goes back to, most recent last: the file and point
    /// before each jump to a definition ([`Editor::remember_jump`]).
    pub(crate) jump_back: Vec<(std::path::PathBuf, usize)>,
    /// Input methods ([`crate::input_method`]).
    pub(crate) input: crate::input_method::InputMethods,
    /// Popups of candidates at point ([`crate::popup`]).
    pub(crate) popups: crate::popup::Popups,
    pub(crate) completion: crate::completion::CompletionState,
    /// The tabulated lists printed into buffers (`tabulated-list-print`).
    pub(crate) tabulated: HashMap<BufferId, crate::tabulated::Printed>,
    /// The buffers being edited as text (wdired's shape).
    pub(crate) edit_sessions: HashMap<BufferId, crate::edit_as_text::EditSession>,
    /// The change across buffers running now ([`Editor::edit_group`]).
    pub(crate) edit_group: Option<crate::edit_group::EditGroup>,
    /// Seconds since the Unix epoch ([`Editor::set_clock`]).
    clock: fn() -> u64,
    /// The monotonic clock questions are timed by ([`Editor::set_monotonic_clock`]).
    pub(crate) monotonic: fn() -> std::time::Instant,
    /// Whether the session is not one the owner sees (Emacs's `noninteractive`): a test, a
    /// bench, a scripted run. A new editor is; the app says it is not
    /// ([`Editor::set_noninteractive`], decision 0151).
    noninteractive: bool,
    /// The front end's input is a script's (`--script`): no front-end proof
    /// ([`Editor::set_scripted_input`]).
    pub(crate) scripted_input: bool,
    /// Where this session keeps what it remembers (Emacs's `user-emacs-directory`): the
    /// app's `~/Library/Application Support/edom`; `None` keeps everything in memory.
    user_data_dir: Option<std::path::PathBuf>,
    /// The init files have loaded and `after-init-hook` has run.
    init_done: bool,
    /// How long keys are ignored once a question only the owner answers appears
    /// ([`Editor::set_question_delay`], SEC-0086).
    pub(crate) question_delay: std::time::Duration,
    /// Whether what runs now is the direct effect of the owner's last key (its command, the
    /// Lisp command it invoked, a prompt it answered going on): a prompt opened otherwise
    /// ignores keys typed as it appears (spec/input/minibuffer.md#R76).
    pub(crate) owner_key: bool,
    /// Directory buffers.
    pub(crate) pdf: crate::pdf::Pdfs,
    /// The undo tree's visualizer and where file histories are kept.
    pub(crate) undo_viz: crate::undo_viz::VizState,
    /// The transient menus and the one that is open ([`crate::transient`]).
    pub(crate) transient: crate::transient::TransientState,
    /// The packages, what each registered and the state each keeps ([`crate::package`]).
    pub(crate) packages: crate::package::Packages,
    /// The core's settings and where every setting was set from (decision 0053).
    pub(crate) settings: crate::settings::Settings,
    /// The minor modes (decision 0057).
    pub(crate) modes: crate::mode::Modes,
    /// The major modes and each buffer's (decision 0061).
    pub(crate) major_modes: crate::major_mode::MajorModes,
    /// Advice on commands from Lisp (decision 0060).
    pub(crate) advice: crate::advice::AdviceTable,
    /// Large directories being listed for a prompt (decision 0116).
    pub(crate) dir_listings: crate::files::DirListings,
    /// What the visited files were when read or saved, and the thread that watches them
    /// for changes on disk (FILES-0016).
    pub(crate) auto_revert: crate::auto_revert::AutoRevert,
    /// Auto-saving (FILES-0018).
    pub(crate) auto_save: crate::auto_save::AutoSave,
    /// The prompt a Lisp command waits on, and the answers for the host (decision 0075).
    pub(crate) lisp_reads: crate::lisp_read::LispReads,
    /// `/usr/bin/caffeinate`, while it keeps the Mac awake ([`crate::caffeinate`]).
    pub(crate) caffeinate: crate::caffeinate::CaffeinateState,
    /// Background jobs and what they hand back ([`crate::jobs`]).
    pub(crate) jobs: crate::jobs::Jobs,
    /// The diagnostics' counts by buffer and owner ([`crate::diagnostics`]).
    pub(crate) diagnostics: crate::diagnostics::Diagnostics,
    /// The location lists `next-error` moves through ([`crate::locations`]).
    pub(crate) locations: crate::locations::Locations,
    /// The process buffers' logs ([`crate::compile`]).
    pub(crate) compilations: crate::compile::Compilations,
    /// Text the system types: what is being composed ([`crate::system_text`]).
    pub(crate) system_text: crate::system_text::SystemText,
    /// Shares asked of the host's share picker ([`crate::share`]).
    pub(crate) shares: crate::share::Shares,
    /// What `use-package` declared, fetched and loaded (decision 0065).
    pub(crate) use_packages: crate::package::use_package::UsePackages,
    /// The owner's init file and the record of its digest ([`crate::init_file`]).
    pub(crate) init_file: crate::init_file::InitFile,
    /// The browsing history and the URL prompt ([`crate::history`]).
    pub(crate) browsing: crate::history::History,
    /// `auto-fill-mode` and the fill column of each buffer ([`crate::fill`]).
    pub(crate) fill: crate::fill::FillState,
    /// What the owner picked from lists (decision 0049).
    pub(crate) picks: crate::picks::Picks,
    /// visual-fill-column per buffer and the global wrapping modes (EN-0008).
    pub(crate) wrap_modes: crate::wrap::WrapModes,
    /// `display-line-numbers-mode` per buffer, the global mode and its settings (EN-0018).
    pub(crate) line_numbers: crate::line_numbers::LineNumberState,
    /// The spell checker the front end gave (the system's), for the jinx package, and how
    /// many times it was given (decision 0030).
    pub(crate) spell_checker: (Option<std::sync::Arc<dyn crate::spell::SpellChecker>>, u64),
}

/// The system's clock in seconds since the Unix epoch.
fn system_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Default for Editor {
    fn default() -> Self {
        Editor::new()
    }
}

pub(crate) fn unknown_buffer(id: BufferId) -> WireError {
    WireError::new(error_kind::UNKNOWN_BUFFER, format!("no buffer {id}"))
}

/// Whether an otherwise unbound sequence types a character.
fn self_inserts(keys: &[KeyChord]) -> bool {
    matches!(keys, [chord] if chord.text().is_some())
}

/// The most a message says, in bytes: a longer one is cut at a character boundary and
/// ends with `…` (spec/engine/rendering.md#R85, #R86).
pub const MESSAGE_LIMIT: usize = 64 * 1024;

/// `text` as the echo area and `*Messages*` keep it: without the characters that hide or
/// reorder text (bidirectional controls, zero widths), other control characters than a line
/// feed and a tab as spaces, at most [`MESSAGE_LIMIT`] bytes.
pub(crate) fn echo_text(text: String) -> String {
    let clean = !text
        .chars()
        .any(|c| crate::unicode::hides_text(c) || (c.is_control() && !matches!(c, '\n' | '\t')));
    let mut text = if clean {
        text
    } else {
        text.chars()
            .filter(|c| !crate::unicode::hides_text(*c))
            .map(|c| {
                if c.is_control() && !matches!(c, '\n' | '\t') {
                    ' '
                } else {
                    c
                }
            })
            .collect()
    };
    if text.len() > MESSAGE_LIMIT {
        let mut cut = MESSAGE_LIMIT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push('\u{2026}');
    }
    text
}

impl Editor {
    /// An editor with one empty text buffer and the default native commands and bindings.
    pub fn new() -> Editor {
        let mut editor = Editor {
            tree: Tree::new(),
            projections: Projections::default(),
            explicit_focus: None,
            current: 0,
            commands: HashMap::new(),
            evaluators: std::collections::HashSet::new(),
            freed_names: HashMap::new(),
            acting: crate::principal::Principal::EDOM,
            acting_chain: Vec::new(),
            read_no_follow: false,
            acting_class: None,
            owner_packages: None,
            every_package_owner: false,
            edits_only: std::collections::HashSet::new(),
            reload_init_requested: false,
            keymaps: Keymaps::default(),
            self_insert: Arc::from(SELF_INSERT),
            pending: Vec::new(),
            pending_principal: None,
            running_deferred: false,
            keymap_wait: None,
            replay_keys: Vec::new(),
            kmacro: Default::default(),
            describing: false,
            describing_briefly: false,
            help: Default::default(),
            theme: Default::default(),
            faces: Default::default(),
            fonts: Default::default(),
            message: None,
            messages: Default::default(),
            log: Vec::new(),
            state_before: Vec::new(),
            history: UndoTree::new(),
            next_group: 0,
            active_group: None,
            held_group: None,
            depth: 0,
            native_running: Vec::new(),
            effect_frames: Vec::new(),
            effect_violations: Vec::new(),
            progress: crate::progress::Reporters::default(),
            timers: crate::timers::Timers::default(),
            lisp_overlays: Default::default(),
            lisp_library: Default::default(),
            lisp_regexps: Default::default(),
            saves: None,
            amalgamate: false,
            undo_refused: false,
            undo_denied: None,
            amalgam: None,
            prefix: None,
            prefix_layer_on: false,
            keep: Keep::default(),
            goal_column: None,
            kill_ring: Vec::new(),
            kills: crate::clipboard::Kills::default(),
            last_was_kill: false,
            last_kill_by: None,
            regions: crate::region::Regions::default(),
            readers: crate::simple::Readers::default(),
            shadowed_natives: HashMap::new(),
            functions: Default::default(),
            last_value: Value::nil(),
            last_yank: None,
            track_changes: false,
            summaries: Vec::new(),
            cancel: false,
            requests: Requests::default(),
            frames: crate::frame::Frames::default(),
            windows: WindowState::default(),
            session: crate::session::SessionState::default(),
            evil: Evil::default(),
            minibuffer: MinibufferState::default(),
            which_key: WhichKeyState::default(),
            blink: crate::blink::BlinkState::default(),
            browser: Browser::new(),
            search: SearchState::default(),
            broker: crate::broker::Broker::default(),
            visits: HashMap::new(),
            max_file_size: crate::files::DEFAULT_MAX_FILE_SIZE,
            mode_line: crate::mode_line::ModeLineState::default(),
            workspaces: Vec::new(),
            workspace: 0,
            recent_workspaces: Vec::new(),
            history_scope: UndoScope::Unset,
            parked: HashMap::new(),
            forced_group: None,
            invoke_caller: None,
            then_lisp: None,
            blocker: crate::blocker::Blocker::default(),
            pickers: crate::pickers::Pickers::default(),
            terminals: crate::terminal::Terminals::default(),
            edit_server: crate::edit_server::EditServer::default(),
            remote_control: crate::remote_control::RemoteControl::default(),
            remote: crate::remote::RemoteState::default(),
            system_open: crate::system_open::SystemOpenState::default(),
            procs: crate::procs::Procs::default(),
            next_range: 0,
            ranges_generation: 0,
            jump_back: Vec::new(),
            input: crate::input_method::InputMethods::default(),
            popups: crate::popup::Popups::default(),
            completion: crate::completion::CompletionState::default(),
            tabulated: HashMap::new(),
            edit_sessions: HashMap::new(),
            edit_group: None,
            clock: system_clock,
            monotonic: std::time::Instant::now,
            question_delay: std::time::Duration::ZERO,
            owner_key: false,
            noninteractive: true,
            scripted_input: false,
            user_data_dir: None,
            init_done: false,
            pdf: crate::pdf::Pdfs::default(),
            undo_viz: crate::undo_viz::VizState::default(),
            transient: crate::transient::TransientState::default(),
            packages: crate::package::Packages::default(),
            settings: crate::settings::Settings::default(),
            modes: crate::mode::Modes::default(),
            major_modes: crate::major_mode::MajorModes::default(),
            advice: crate::advice::AdviceTable::default(),
            dir_listings: crate::files::DirListings::default(),
            auto_revert: crate::auto_revert::AutoRevert::default(),
            auto_save: crate::auto_save::AutoSave::default(),
            lisp_reads: crate::lisp_read::LispReads::default(),
            caffeinate: crate::caffeinate::CaffeinateState::default(),
            jobs: crate::jobs::Jobs::default(),
            diagnostics: Default::default(),
            locations: Default::default(),
            compilations: Default::default(),
            system_text: Default::default(),
            shares: crate::share::Shares::default(),
            use_packages: Default::default(),
            init_file: crate::init_file::InitFile::default(),
            browsing: crate::history::History::default(),
            fill: crate::fill::FillState::default(),
            picks: crate::picks::Picks::default(),
            wrap_modes: crate::wrap::WrapModes::default(),
            line_numbers: crate::line_numbers::LineNumberState::default(),
            spell_checker: (None, 0),
        };
        editor.keymaps.define(GLOBAL_LAYER, GLOBAL_PRECEDENCE);
        editor
            .keymaps
            .set_everywhere(GLOBAL_LAYER, true)
            .expect("just defined");
        editor
            .keymaps
            .define(UNIVERSAL_ARGUMENT_LAYER, OVERRIDE_PRECEDENCE);
        editor.init_workspaces();
        editor.install_defaults();
        crate::focus::install(&mut editor);
        crate::evil::commands::declare_layers(&mut editor);
        crate::minibuffer::install(&mut editor);
        crate::lisp_read::install(&mut editor);
        crate::files::install(&mut editor);
        crate::auto_revert::install(&mut editor);
        crate::auto_save::install(&mut editor);
        crate::this_file::install(&mut editor);
        crate::workspace::install(&mut editor);
        crate::window::install(&mut editor);
        crate::frame::install(&mut editor);
        crate::search::install(&mut editor);
        crate::browse::install(&mut editor);
        crate::which_key::install(&mut editor);
        crate::web::install(&mut editor);
        crate::web_profile::install(&mut editor);
        crate::clipboard::install(&mut editor);
        crate::blocker::install(&mut editor);
        crate::pickers::install(&mut editor);
        crate::terminal::install(&mut editor);
        crate::command_keys::install(&mut editor);
        crate::edit_server::install(&mut editor);
        crate::remote_control::install(&mut editor);
        crate::progress::install(&mut editor);
        crate::timers::install(&mut editor);
        crate::lisp_text::install(&mut editor);
        crate::undo_limit::install(&mut editor);
        crate::pdf::install(&mut editor);
        crate::undo_viz::install(&mut editor);
        crate::transient::install(&mut editor);
        crate::key_repeat::install(&mut editor);
        crate::messages::install(&mut editor);
        crate::theme::install(&mut editor);
        crate::faces::install(&mut editor);
        crate::unicode::install(&mut editor);
        crate::font::install(&mut editor);
        crate::input_method::install(&mut editor);
        crate::trust::install(&mut editor);
        crate::library_approval::install(&mut editor);
        crate::package::install(&mut editor);
        crate::major_mode::install(&mut editor);
        crate::mode::install(&mut editor);
        crate::grants::install(&mut editor);
        crate::package::use_package::install(&mut editor);
        crate::undo_history::install(&mut editor);
        crate::session::install(&mut editor);
        crate::history::install(&mut editor);
        crate::mode_line::install(&mut editor);
        crate::remote::install(&mut editor);
        crate::caffeinate::install(&mut editor);
        crate::locations::install(&mut editor);
        crate::lisp_library::install(&mut editor);
        crate::share::install(&mut editor);
        crate::fill::install(&mut editor);
        crate::indent::install(&mut editor);
        crate::list_rows::install(&mut editor);
        crate::placement::install(&mut editor);
        crate::wrap::install(&mut editor);
        crate::line_numbers::install(&mut editor);
        // Last: some of its keys replace other modules' (docs/notes/owner-keys.md).
        crate::misc_commands::install(&mut editor);
        crate::init_file::install(&mut editor);
        crate::settings::install(&mut editor);
        crate::eval::install(&mut editor);
        crate::help::install(&mut editor);
        // Emacs's editing keys, the mark and replacing (decisions 0140, 0141, 0144).
        crate::region::install(&mut editor);
        crate::savehist::install(&mut editor);
        crate::blink::install(&mut editor);
        crate::simple::install(&mut editor);
        crate::replace::install(&mut editor);
        // Evil is defined from the start and off: `evil-mode` turns it on at run time, and
        // the leader map is there without it, under `C-c SPC` (decisions 0142, 0143).
        editor.install_evil();
        crate::evil::leader::install(&mut editor);
        crate::evil::toggle::install(&mut editor);
        // Keyboard macros, Emacs's and evil's `q` and `@` (decision 0173).
        crate::kmacro::install(&mut editor);
        // Completion at point (company's front end), S12 of the package model.
        crate::completion::install(&mut editor);
        editor
    }

    // ----- the tree and its buffers --------------------------------------------------------

    /// The node tree. Buffers are its text nodes.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    pub fn current_buffer(&self) -> BufferId {
        self.current
    }

    pub fn buffer(&self, id: BufferId) -> Option<&Buffer> {
        self.tree.buffer(id)
    }

    /// Ids of all text buffers, in creation order.
    pub fn buffers(&self) -> Vec<BufferId> {
        self.tree.buffers().map(Buffer::id).collect()
    }

    /// A buffer's name: the one it was created with, or, for a buffer that visits a file,
    /// the file's name, made unique among the buffers ([`Editor::buffer_file`]).
    pub fn buffer_name(&self, id: BufferId) -> Option<&str> {
        let node = self.tree.node(id)?;
        node.as_text().map(|_| node.name())
    }

    /// The first buffer with this name.
    pub fn find_buffer(&self, name: &str) -> Option<BufferId> {
        self.tree
            .iter()
            .find(|n| n.name() == name && self.tree.is_buffer(n.id()))
            .map(|n| n.id())
    }

    /// Create an empty text buffer in the current workspace. It does not become current.
    pub fn create_buffer(&mut self, name: &str) -> BufferId {
        let buffer = self
            .create_buffer_in(self.workspace, name)
            .expect("a workspace takes children");
        self.wrap_global_modes_for(buffer);
        buffer
    }

    /// Create an empty text buffer under `parent`, which must be the root or a container. A
    /// buffer below a workspace's node belongs to that workspace; one created anywhere else
    /// belongs to none and is offered in every workspace.
    pub fn create_buffer_in(&mut self, parent: NodeId, name: &str) -> Result<BufferId, WireError> {
        self.create_text_node(parent, name, "")
    }

    /// Create a text buffer under `parent` that starts with `text`. The text is what the
    /// node is created with: it is not a transaction and undo cannot remove it.
    pub fn create_text_node(
        &mut self,
        parent: NodeId,
        name: &str,
        text: &str,
    ) -> Result<BufferId, WireError> {
        let (id, _document) = self.tree.add_document(parent, name, text)?;
        self.note_session_change();
        let layer = buffer_layer(id);
        self.keymaps.define(&layer, BUFFER_PRECEDENCE);
        self.keymaps
            .set_in_buffer(&layer, id, true)
            .expect("just defined");
        Ok(id)
    }

    /// Create a container node under `parent`, which must be the root or a container.
    pub fn create_container(&mut self, parent: NodeId, name: &str) -> Result<NodeId, WireError> {
        self.create_element(parent, name, "group")
    }

    /// Create a named element with local name `tag` under `parent`. Like buffer creation,
    /// this is not a transaction.
    pub(crate) fn create_element(
        &mut self,
        parent: NodeId,
        name: &str,
        tag: &str,
    ) -> Result<NodeId, WireError> {
        self.tree.add(parent, name, |_| {
            NodeKind::Element(ElementData::new(tag, &[]))
        })
    }

    /// Make `id` the current buffer: the one keys act on. A buffer of another workspace
    /// makes that workspace current too. While a prompt is active the minibuffer stays
    /// current and this fails; the minibuffer itself becomes current only through
    /// [`Editor::prompt`].
    pub fn switch_to_buffer(&mut self, id: BufferId) -> Result<(), WireError> {
        self.buf(id)?;
        if self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Cannot switch buffers while the minibuffer is active",
            ));
        }
        if self.minibuffer_buffer() == Some(id) {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "The minibuffer is current only while it prompts",
            ));
        }
        // A guest of the current workspace is shown here (WIN-0020); any other buffer in its
        // own workspace.
        let workspace = match self.workspace_may_show(self.workspace, id) {
            true => self.workspace,
            false => self.buffer_workspace(id).unwrap_or(self.workspace),
        };
        self.show(workspace, id);
        // A page another window shows comes here; that window shows another buffer.
        self.settle_native_views();
        Ok(())
    }

    /// The buffers of the current workspace in the order to offer them: those that have
    /// been current there, most recently used first (the current one leads), then the rest
    /// in creation order. Buffers that belong to no workspace are included. The minibuffer
    /// is left out.
    pub fn recent_buffers(&self) -> Vec<BufferId> {
        self.recent_buffers_in(self.workspace)
    }

    /// The buffer that was in use before the current one in the current workspace, if the
    /// workspace has another buffer.
    pub fn last_buffer(&self) -> Option<BufferId> {
        let main = self.main_buffer();
        self.recent_buffers().into_iter().find(|id| *id != main)
    }

    pub fn rename_node(&mut self, id: NodeId, name: &str) {
        self.tree.rename(id, name);
        // A buffer's document element carries the buffer's name.
        if let Some(document) = self.tree.document_of(id) {
            self.tree.rename(document, name);
        }
    }

    /// Move a node below another container; a buffer moves with its document element. Only
    /// used while the editor is set up.
    pub(crate) fn reparent_node(&mut self, id: NodeId, parent: NodeId) {
        let id = self.tree.document_of(id).unwrap_or(id);
        self.tree
            .reparent(id, parent)
            .expect("both nodes exist and the parent takes children");
    }

    /// Record that the buffer's content is what its file holds.
    pub fn mark_saved(&mut self, id: BufferId) {
        if let Some(buf) = self.tree.buffer_mut(id) {
            buf.saved_state = buf.content_state;
        }
    }

    /// Remove a text buffer from the tree. See [`Editor::remove_node`].
    pub fn remove_buffer(&mut self, id: BufferId) -> Result<(), WireError> {
        self.buf(id)?;
        self.remove_node(id)
    }

    /// The `document` element that holds a buffer's text leaf.
    pub fn buffer_document(&self, id: BufferId) -> Option<NodeId> {
        self.tree.document_of(id)
    }

    /// Make a buffer refuse edits, or accept them again. A refused edit fails with the
    /// error kind [`crate::READ_ONLY`] and changes nothing; point still moves.
    pub fn set_buffer_read_only(&mut self, id: BufferId, on: bool) -> Result<(), WireError> {
        self.buf(id)?;
        if let Some(buf) = self.tree.buffer_mut(id) {
            buf.read_only = on;
        }
        Ok(())
    }

    /// Take only the owner's edits in buffer `id` (`on`), or anyone's: for a buffer whose
    /// text a program runs or writes back (a rebase's list, an editable export), which a
    /// guarded package or remote control could otherwise fill with what then runs as the
    /// owner (spec/security/principals.md#R44, magit.md D14, wgrep.md D4).
    pub fn set_buffer_owner_edits_only(&mut self, id: BufferId, on: bool) -> Result<(), WireError> {
        self.buf(id)?;
        if let Some(buf) = self.tree.buffer_mut(id) {
            buf.owner_edits_only = on;
        }
        Ok(())
    }

    /// Refuse an edit of `buffer` by a principal other than the owner when the buffer takes
    /// only the owner's.
    pub(crate) fn refuse_others_edit(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.decide_now(RequestKind::EditBuffer { buffer })?;
        Ok(())
    }

    /// Give a buffer a rendered form: build the element tree `content` describes under the
    /// buffer's `document` element, after its text leaf, and return the id of its top
    /// element. A renderer shows the elements. The buffer's text becomes the text
    /// projection of the elements ([`crate::Projection`]) and is kept in step with them, so
    /// point, motions, search and selection work on the page; [`Editor::position`] says
    /// which node point is in. An earlier rendered form is replaced.
    ///
    /// Like loading a file's text into a new buffer, this is not a transaction and undo does
    /// not go back past it. The new nodes are ordinary nodes of the tree afterwards: text
    /// below them is inline text, not buffers. A buffer whose text has been edited is
    /// refused ([`crate::READ_ONLY`] is not required, but the caller will want it): its undo
    /// history is about text that would no longer be there.
    pub fn attach_document(
        &mut self,
        buffer: BufferId,
        content: &NodeSpec,
    ) -> Result<NodeId, WireError> {
        let Some(document) = self.tree.document_of(buffer) else {
            return Err(unknown_buffer(buffer));
        };
        let authority = self
            .tree
            .node(document)
            .map_or(Authority::Owned, Node::authority);
        let form = RenderedForm::build(&self.tree.ids(), content.clone(), authority);
        self.attach_rendered(buffer, form)
    }

    /// [`Editor::attach_document`] with content that was built, projected and turned into
    /// the buffer's text elsewhere ([`RenderedForm::build`], on any thread). What is left
    /// to do here does not grow with the content: its nodes are moved into the tree by
    /// pointer, the text and the projection are taken as they come. The nodes of an earlier
    /// rendered form are walked once and freed on another thread.
    pub fn attach_rendered(
        &mut self,
        buffer: BufferId,
        form: RenderedForm,
    ) -> Result<NodeId, WireError> {
        let Some(document) = self.tree.document_of(buffer) else {
            return Err(unknown_buffer(buffer));
        };
        let top = form.fragment.top();
        if form
            .fragment
            .node(top)
            .is_none_or(|node| node.element().is_none())
        {
            return Err(WireError::new(
                crate::tree::NOT_AN_ELEMENT,
                "a rendered document starts with an element",
            ));
        }
        let leaf = self.buf(buffer)?;
        if leaf.content_state.is_some() || leaf.is_modified() {
            return Err(WireError::new(
                crate::buffer::EDITED,
                format!(
                    "Buffer {} has been edited as text and cannot show a rendered page",
                    self.buffer_name(buffer).unwrap_or("")
                ),
            ));
        }
        let old: Vec<NodeId> = self
            .tree
            .node(document)
            .map(|node| node.children().to_vec())
            .unwrap_or_default();
        let mut removed = Removed::default();
        for child in old.into_iter().filter(|child| *child != buffer) {
            removed.extend(self.tree.remove(child)?);
        }
        removed.drop_elsewhere();
        let RenderedForm {
            fragment,
            mut projection,
            text,
        } = form;
        let top = self.tree.graft(document, usize::MAX, fragment)?;
        // The leaf's text is the projection of the content, which came with it.
        self.tree
            .buffer_mut(buffer)
            .expect("checked")
            .replace_rope(text);
        self.tree.note_text(buffer);
        projection.adopt(&self.tree, document);
        self.projections.set(document, projection);
        Ok(top)
    }

    /// The buffers at or below `id`, parents' before children's. The rendered form of a
    /// document is not looked into: the text in it is inline text, not buffers, and a page
    /// has tens of thousands of nodes.
    fn buffers_below(&self, id: NodeId) -> Vec<BufferId> {
        let mut buffers = Vec::new();
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            let Some(node) = self.tree.node(next) else {
                continue;
            };
            if node.as_text().is_some() {
                if self.tree.is_buffer(next) {
                    buffers.push(next);
                }
                continue;
            }
            let document = node.element().is_some_and(|e| e.is_buffer_document());
            for child in node.children().iter().rev() {
                if !document || self.tree.buffer(*child).is_some() {
                    stack.push(*child);
                }
            }
        }
        buffers
    }

    /// Remove a node and everything below it from the tree. The root and the minibuffer
    /// cannot be removed.
    ///
    /// Removal is not a transaction and cannot be undone. For each buffer removed: its
    /// transactions stay in the log, which is a record of what happened, and name an id that
    /// is never used again; undo and redo pass over them, so an undo step that only touched
    /// removed buffers is skipped and a step that also touched others undoes the rest; its
    /// keymap layer is deleted and it leaves every layer's list of buffers; the file it
    /// visited is no longer visited. A workspace whose current buffer goes shows its most
    /// recently used other buffer, or a new empty `*scratch*` when it has none left. While a
    /// prompt is open the same is done to the buffer the prompt will return to.
    ///
    /// Removing a workspace's node removes the workspace. If it was the current one, the
    /// most recently used other workspace becomes current, or a new one in the same cell
    /// when it was the last.
    pub fn remove_node(&mut self, id: NodeId) -> Result<(), WireError> {
        if self.tree.node(id).is_none() {
            return Err(WireError::new(UNKNOWN_NODE, format!("no node {id}")));
        }
        // A buffer goes with its document element.
        let id = self.tree.document_of(id).unwrap_or(id);
        let buffers = self.buffers_below(id);
        if self
            .minibuffer_buffer()
            .is_some_and(|m| buffers.contains(&m))
        {
            return Err(WireError::new(
                CANNOT_REMOVE,
                "The minibuffer cannot be removed",
            ));
        }
        self.projections.forget_within(&self.tree, id);
        // Global marks and jumps into the buffers keep their files' places.
        self.evil_marks_before_removal(&buffers);
        self.tree.remove(id)?.drop_elsewhere();
        for buffer in &buffers {
            self.browser.forget(*buffer);
            self.keymaps.remove_layer(&buffer_layer(*buffer));
            self.keymaps.forget_buffer(*buffer);
            // Before its file is forgotten: its auto-save file goes (FILES-0018).
            self.auto_save_forget(*buffer, false);
            self.visits.remove(buffer);
            self.remote_forget_buffer(*buffer);
            self.auto_revert_forget(*buffer);
            self.evil_forget_buffer(*buffer);
            self.fill_forget_buffer(*buffer);
            self.settings_forget_buffer(*buffer);
            self.wrap_forget_buffer(*buffer);
            self.line_numbers_forget_buffer(*buffer);
            self.terminals_forget(*buffer);
            self.edit_server_forget(*buffer);
            self.input_method_forget(*buffer);
            self.popups_forget(*buffer);
            self.completion_forget_buffer(*buffer);
            self.pdf_forget(*buffer);
            self.undo_viz.forget(*buffer);
            self.packages_buffer_removed(*buffer);
            // After kill-buffer-hook, whose local functions run for it (decision 0062).
            self.lisp_hooks_forget_buffer(*buffer);
            self.messages_forget(*buffer);
        }
        self.refresh_buffer_names();
        self.amalgam = None;
        self.workspaces_after_removal(&buffers);
        // Their undo trees go once no workspace shows them (decision 0155).
        for buffer in &buffers {
            self.undo_forget_buffer(*buffer);
        }
        Ok(())
    }

    /// Text of the current buffer.
    pub fn text(&self) -> String {
        self.current().text()
    }

    /// Point of the current buffer.
    pub fn point(&self) -> usize {
        self.current().point()
    }

    /// Move point of `buffer`. Not an undoable change (effect class `local`).
    pub fn set_point(&mut self, buffer: BufferId, pos: usize) -> Result<(), WireError> {
        self.edit(buffer, TxnSource::Native, None, |rec| rec.set_point(pos))?;
        Ok(())
    }

    /// The echo-area message left by the last command, if any.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Show `message` in the echo area and add it to `*Messages*` (decision 0026). It is
    /// cleaned and cut first ([`echo_text`]): what it says may come from outside (a file's
    /// name, a server's error).
    pub fn set_message(&mut self, message: impl Into<String>) {
        let message = echo_text(message.into());
        self.log_message(&message);
        self.message = Some(message);
    }

    /// Show in the echo area and `*Messages*` the failures that lose or stop keeping the
    /// owner's state said since the last call ([`edom_protocol::log::lost`]: the session, an
    /// undo history, the picks or a history not written, a run without the one-edom lock),
    /// each kind once a run: an app started from the Finder has no standard error
    /// (spec/shell/app.md#R115). The host calls it while a frame is up. Whether any was
    /// shown.
    pub fn show_lost_state(&mut self) -> bool {
        let lost = edom_protocol::log::take_lost();
        for message in &lost {
            self.set_message(message.clone());
        }
        !lost.is_empty()
    }

    /// Show `message` in the echo area without adding it to `*Messages*`: what is said
    /// again and again as point moves (the diagnostic at point), as Emacs's eldoc.
    pub fn set_message_unlogged(&mut self, message: impl Into<String>) {
        self.message = Some(echo_text(message.into()));
    }

    /// Clear the echo area if it still says `message` (cleaned as [`Editor::set_message`]
    /// cleans it), as something that said it ends.
    pub(crate) fn clear_message_if(&mut self, message: &str) {
        if self.message.as_deref() == Some(echo_text(message.to_owned()).as_str()) {
            self.message = None;
        }
    }

    // ----- requests to the host ------------------------------------------------------------

    /// Take what commands have asked the host to do since the last call.
    /// A quit waits while a package holds it (a save out to a helia sync replica,
    /// HEL-0014, at most its timeout): the request is kept and given once it lets go.
    pub fn take_requests(&mut self) -> Requests {
        let hold = self.requests.quit && self.packages_hold_quit();
        let mut requests = std::mem::take(&mut self.requests);
        if hold {
            requests.quit = false;
            self.requests.quit = true;
            self.requests.restart = std::mem::take(&mut requests.restart);
        }
        requests
    }

    /// Whether a command (`keyboard-quit`) has asked since the last call that work running
    /// in the background be cancelled. The session takes this after each key and tells the
    /// Lisp runtime to stop the commands that overran their budget.
    pub fn take_cancel(&mut self) -> bool {
        std::mem::take(&mut self.cancel)
    }

    /// Ask that background work be cancelled ([`Editor::take_cancel`]).
    pub fn request_cancel(&mut self) {
        self.cancel = true;
    }

    /// Ask the host application to quit. A host without a window ignores this.
    pub fn request_quit(&mut self) {
        self.requests.quit = true;
    }

    /// Whether a quit has been asked for and not yet taken ([`Editor::take_requests`]).
    pub fn quit_requested(&self) -> bool {
        self.requests.quit
    }

    /// Ask the front end to take the focused frame into the system's full screen, or out
    /// of it (`toggle-frame-fullscreen`).
    pub fn request_fullscreen_toggle(&mut self) {
        self.requests.fullscreen = !self.requests.fullscreen;
    }

    /// Ask the host application to quit and start again (`restart-edom`). A host without a
    /// window ignores this.
    pub fn request_restart(&mut self) {
        self.requests.quit = true;
        self.requests.restart = true;
    }

    /// Scroll the selected window by `lines`. A buffer of lines is scrolled by the core
    /// ([`crate::WindowView::top_line`]); for a rendered page the request is kept for the
    /// host ([`Editor::take_window_scrolls`]), and a web page is scrolled by the web view
    /// that shows it.
    pub fn request_scroll(&mut self, lines: i64) {
        if self.web_scroll_lines(self.main_buffer(), lines) {
            return;
        }
        self.scroll_selected_window(lines);
    }

    /// How many text lines the selected window shows. Scrolling commands move by fractions
    /// of this. See [`Editor::window_size`].
    pub(crate) fn selected_window_lines(&self) -> usize {
        self.window_size(self.selected_window())
            .map_or_else(|| self.workspace_area(self.workspace).0, |(lines, _)| lines)
    }

    fn current(&self) -> &Buffer {
        self.tree
            .buffer(self.current)
            .expect("the current buffer exists")
    }

    pub fn buf(&self, id: BufferId) -> Result<&Buffer, WireError> {
        self.tree.buffer(id).ok_or_else(|| unknown_buffer(id))
    }

    // ----- commands ------------------------------------------------------------------------

    /// Define or redefine a native command and bind its keys (decision 0059):
    /// `ed.define_command(Command::new(name, effect, doc, here!()).keys(..).run(f))`.
    pub fn define_command(&mut self, command: Command) {
        if command.takes_code() {
            self.evaluators.insert(command.name().to_owned());
        }
        let (spec, keys, run) = command.into_parts();
        let name = spec.name.clone();
        self.define_command_with(spec, Handler::Native(run));
        for (layer, key) in &keys {
            self.bind_key_str(layer, key, &name)
                .expect("default binding is valid");
        }
    }

    /// Define or redefine a command with its handler, native or the Lisp's.
    pub fn define_command_with(&mut self, spec: CommandSpec, handler: Handler) {
        self.packages.note_command(&spec.name);
        self.commands.insert(
            spec.name.clone(),
            DefinedCommand {
                spec,
                handler,
                package: None,
            },
        );
    }

    /// Say that the command `name`, which may be the Lisp's and defined later, evaluates
    /// code given to it, as [`Command::evaluates`] says of a native one: the core marks the
    /// Lisp commands it hands code to (SEC-0088).
    pub fn mark_evaluates(&mut self, name: &str) {
        self.evaluators.insert(name.to_owned());
    }

    /// Whether the command `name` evaluates code given to it with the owner's rights
    /// ([`Command::evaluates`], [`Editor::mark_evaluates`]).
    pub fn command_evaluates(&self, name: &str) -> bool {
        self.evaluators.contains(name)
    }

    /// Remove a command. Returns whether it existed. Its key bindings stay (a key bound to
    /// a command that is not defined says so when typed).
    pub fn remove_command(&mut self, name: &str) -> bool {
        match self.commands.remove(name) {
            Some(command) => {
                self.note_freed(name, command.package.as_deref());
                true
            }
            None => false,
        }
    }

    /// Remember that the command `name`, defined by `package` (`None`: edom or a native
    /// package), is gone, when it was not a guarded package's (commands R99).
    pub(crate) fn note_freed(&mut self, name: &str, package: Option<&str>) {
        let definer = match package {
            None => "edom".to_owned(),
            Some(package) if self.is_owner_package(package) => package.to_owned(),
            Some(_) => return,
        };
        self.freed_names.insert(name.to_owned(), definer);
    }

    /// Replace the whole text of `buffer` (read-only or not) and put point at `point`,
    /// clamped: for buffers a feature writes itself, such as a log or a listing. Not a
    /// transaction of the undo log, as such buffers keep no undo.
    pub fn replace_buffer_text(&mut self, buffer: BufferId, text: &str, point: usize) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.replace_all(text);
            let end = leaf.len_chars();
            leaf.set_point(point.min(end));
        }
        self.tree.note_text(buffer);
    }

    /// Define or redefine a command the Lisp package `package` implements: its requests
    /// are made as that package ([`crate::grants`]), and `describe-key` names it.
    /// A command of a disabled Lisp package (decision 0050) is kept aside with the package
    /// instead, until it is enabled.
    pub fn define_lisp_command(&mut self, spec: CommandSpec, package: String) {
        // At most 64 KiB of docstring, cut at a character (spec/input/commands.md#R93).
        let mut spec = spec;
        cut_lisp_doc(&mut spec.doc);
        let command = DefinedCommand {
            spec,
            handler: Handler::Remote,
            package: Some(package),
        };
        // A use-package stub is its package's command to replace, not a native command
        // to keep for later (decision 0065).
        let stub = self.is_lazy_stub(&command.spec.name);
        self.lazy_stub_replaced(&command.spec.name);
        let name = command.spec.name.clone();
        let native = self
            .commands
            .get(&name)
            .filter(|c| !stub && c.handler.kind() == HandlerKind::Native)
            .cloned();
        if let Some(native) = native {
            self.shadowed_natives.entry(name).or_insert(native);
        }
        if let Some(command) = self.lisp_keep_command(command) {
            self.commands.insert(command.spec.name.clone(), command);
        }
    }

    /// Whether Lisp package `package` may define the command `name`: a guarded principal
    /// may not replace a Lisp command another principal defined (the owner's, another
    /// package's), so no package takes over the keys, hooks and `run-command` calls that
    /// name it; a use-package stub of its own package is its own. The owner's code may
    /// replace any Lisp command (spec/lisp/control-library.md#R119).
    pub fn lisp_may_define_command(&self, name: &str, package: &str) -> Result<(), WireError> {
        check_lisp_name(name)?;
        // At most LISP_COMMANDS_MAX from Lisp; redefining one stays allowed (R95).
        if !self.commands.contains_key(name)
            && self
                .commands
                .values()
                .filter(|c| c.handler.kind() == HandlerKind::Remote)
                .count()
                >= LISP_COMMANDS_MAX
        {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                format!("{LISP_COMMANDS_MAX} commands are defined from Lisp already"),
            ));
        }
        let Some(principal) = self.principal_of_package(package) else {
            return Ok(());
        };
        let Some(command) = self.commands.get(name) else {
            // A name the owner's or edom's command had, or one the core calls with what
            // the owner typed (`control-eval-register`), stays theirs while it is gone
            // (commands R99, evil R155).
            if let Some(of) = self.freed_names.get(name) {
                return Err(redefinition_refused(&principal, name, of));
            }
            if self.command_evaluates(name)
                || name == crate::evil::expression::CONTROL_EVAL_REGISTER
            {
                return Err(redefinition_refused(&principal, name, "the owner"));
            }
            return Ok(());
        };
        let theirs = match command.package.as_deref() {
            Some(owner) => owner != package,
            None => false,
        };
        if command.handler.kind() == HandlerKind::Remote && theirs {
            let of = command.package.as_deref().unwrap_or("edom");
            return Err(redefinition_refused(&principal, name, of));
        }
        Ok(())
    }

    /// The Lisp package that defined `name`, if a Lisp package did.
    pub fn command_package(&self, name: &str) -> Option<&str> {
        self.commands.get(name).and_then(|c| c.package.as_deref())
    }

    /// The label shown beside a command a guarded package defined (`[PACKAGE]`, the
    /// package's file name without its directory and extension), wherever it is offered or
    /// described; `None` for edom's and the owner's commands (spec/input/commands.md#R98).
    pub fn command_guarded_label(&self, name: &str) -> Option<String> {
        let package = self.command_package(name)?;
        if self.is_owner_package(package) {
            return None;
        }
        let path = std::path::Path::new(package);
        let short = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| package.to_owned());
        Some(format!("[{}]", crate::unicode::shown_name(&short, 40)))
    }

    /// Replace the handler of the native command `name` by what `wrap` makes of it. Does
    /// nothing for a command that is not native.
    pub fn wrap_native(
        &mut self,
        name: &str,
        wrap: impl FnOnce(crate::command::NativeFn) -> crate::command::NativeFn,
    ) {
        if let Some(command) = self.commands.get_mut(name) {
            if let Handler::Native(run) = &command.handler {
                command.handler = Handler::Native(wrap(run.clone()));
            }
        }
    }

    pub fn command(&self, name: &str) -> Option<&CommandSpec> {
        self.commands.get(name).map(|c| &c.spec)
    }

    /// Whether a command is native or implemented by the Lisp side.
    pub fn command_kind(&self, name: &str) -> Option<HandlerKind> {
        self.commands.get(name).map(|c| c.handler.kind())
    }

    /// Every defined command, sorted by name.
    pub fn commands(&self) -> Vec<&CommandSpec> {
        let mut specs: Vec<_> = self.commands.values().map(|c| &c.spec).collect();
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs
    }

    /// Run a command by name with arguments. A native command finds them in
    /// [`Invocation::args`]; for a Lisp command they are the `args` of the invocation handed
    /// back.
    pub fn run_command_with_args(
        &mut self,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
    ) -> KeyOutcome {
        let outcome = self.run_with(name, prefix_arg, None, args);
        self.which_key_sync();
        outcome
    }

    fn run(
        &mut self,
        name: &str,
        prefix_arg: Option<i64>,
        last_key: Option<KeyChord>,
    ) -> KeyOutcome {
        self.run_with(name, prefix_arg, last_key, Vec::new())
    }

    pub(crate) fn run_with(
        &mut self,
        name: &str,
        prefix_arg: Option<i64>,
        last_key: Option<KeyChord>,
        args: Vec<Value>,
    ) -> KeyOutcome {
        let outermost = self.depth == 0;
        // A command a Lisp command or a hook's function runs (decision 0121).
        let for_lisp = matches!(self.forced_group, Some(Group::Invoke(_)));
        if outermost {
            // A command run by another keeps what the first said (`:x` writes, then
            // closes the window: "Wrote ..." stays).
            self.message = None;
            self.keep = Keep::default();
            // Answering a prompt is not moving on (use-package's late calls), nor is what
            // an init file or a #:config runs.
            if self.minibuffer().is_none() && !self.settings.loading_init {
                self.use_packages_command_starts();
            }
            // A command a Lisp command runs is part of that one (C-g's "the last command").
            if !matches!(self.forced_group, Some(Group::Invoke(_))) {
                self.progress_command_started();
            }
            self.region_command_start(name);
            self.last_value = Value::nil();
        }
        let Some(handler) = self.commands.get(name).map(|c| c.handler.clone()) else {
            if outermost {
                self.end_non_native();
            }
            let error = WireError::new(error_kind::UNKNOWN_COMMAND, format!("no command {name}"));
            self.set_message(error.to_string());
            return KeyOutcome::Failed {
                command: name.to_owned(),
                error,
            };
        };
        // The buffer's file changed on disk since it was read: the first command that
        // would edit it asks first, as Emacs's ask-user-about-supersession-threat does
        // (FILES-0016). The command runs once the answer is y. Only a command the owner
        // runs is held: one a Lisp command or a hook's function runs is part of that one
        // (FILES-0016: "commands run by other commands or by Lisp are not held").
        if outermost && !for_lisp && self.supersession_blocks(name) {
            self.end_non_native();
            return self.ask_supersession(name, prefix_arg, last_key, args);
        }
        // `pre-command-hook`, before the owner's command, native or Lisp, runs (Emacs's
        // command loop); not for one a Lisp command or a hook's function runs.
        if outermost && !for_lisp {
            self.packages_before_command();
        }
        // Lisp advice (decisions 0060, 0185): a command with Lisp advice, native or Lisp, is
        // the Lisp's to run, with that advice around it; the innermost advice runs it as it
        // is defined, with its native advice. Only where a key, a prompt or Lisp runs it: a
        // native command run inside another runs only its native advice (the editor's
        // thread never waits for a runtime).
        let advice = match self.take_advice_bypass(name) || !outermost {
            true => Vec::new(),
            false => self.command_advice(name),
        };
        // A playing keyboard macro runs an external command only once the owner said yes
        // (spec/input/kmacro.md#R60), whatever runs it at whatever depth.
        if let Some(effect) = self.command(name).map(|spec| spec.effect) {
            // And an inline `.` stops before one (spec/input/evil.md#R138).
            let may = self
                .decide_now(RequestKind::RunInPlayback { name, effect })
                .map_err(WireError::from);
            if let Err(error) = may {
                if outermost {
                    self.end_non_native();
                }
                self.set_message(error.to_string());
                return KeyOutcome::Failed {
                    command: name.to_owned(),
                    error,
                };
            }
        }
        // A Lisp command started for another principal is checked before its invoke is
        // sent, as a native one is below (spec/security/principals.md#R61).
        if matches!(handler, Handler::Remote) {
            if let Err(refusal) = self.decide_now(RequestKind::RunLisp { name }) {
                if outermost {
                    self.end_non_native();
                }
                self.set_message(refusal.error.to_string());
                return KeyOutcome::Failed {
                    command: name.to_owned(),
                    error: refusal.error,
                };
            }
        }
        if !advice.is_empty() || matches!(handler, Handler::Remote) {
            if outermost {
                self.end_non_native();
            }
            return KeyOutcome::Remote(RemoteInvocation {
                command: name.to_owned(),
                args,
                buffer: self.current,
                point: self.point() as u64,
                point_max: self.current().len_chars() as u64,
                rev: self.current().rev(),
                focus: self.focus(),
                prefix_arg,
                advice,
                principal: self.acting.clone(),
                chain: self.acting_chain.clone(),
            });
        }
        // Whatever runs it, at whatever depth: a principal other than the owner runs only
        // what it may (SEC-0091), and a command inside one a Lisp command asked for is held
        // to that command's class.
        if let Err(error) = self.may_run_native_now(name, &args, outermost) {
            if outermost {
                self.end_non_native();
            }
            self.set_message(error.to_string());
            return KeyOutcome::Failed {
                command: name.to_owned(),
                error,
            };
        }
        match handler {
            Handler::Remote => unreachable!("handed to the Lisp above"),
            Handler::Native(run) => {
                if outermost {
                    self.transient_before_command(name);
                }
                let invocation = Invocation {
                    command: name.to_owned(),
                    buffer: self.current,
                    prefix_arg,
                    last_key,
                    args,
                };
                if outermost {
                    self.active_group = Some(match self.forced_group.take() {
                        Some(group) => {
                            self.amalgam = None;
                            group
                        }
                        None => self.command_group(name),
                    });
                }
                self.depth += 1;
                let log_start = self.log.len();
                self.effect_frames.push(0);
                self.native_running.push(name.to_owned());
                // Its native advice around it, at any depth (decision 0185, model R10).
                let result = self.run_native_advised(name, &invocation, &|ed, inv| run(ed, inv));
                self.native_running.pop();
                self.check_native_effect(name, log_start);
                self.depth -= 1;
                // Only the outermost command hands a Lisp command on; one run by another
                // command, or that failed, does not.
                let mut then_lisp = self
                    .then_lisp
                    .take()
                    .filter(|_| outermost && result.is_ok());
                // A buffer turned to a mode with a Lisp body: the body runs as the rest of
                // this command (decision 0078).
                if outermost && result.is_ok() && then_lisp.is_none() {
                    then_lisp = self
                        .next_mode_body()
                        .map(|args| (crate::major_mode::RUN_MODE_BODY.to_owned(), args));
                }
                if outermost {
                    self.transient_after_command();
                    self.active_group = None;
                    self.end_command();
                    self.evil_after_command();
                    self.windows_after_command();
                    self.minibuffer_refresh();
                    self.remote_control_note_command(name);
                    // Before the packages' post-command work: a buffer remote control
                    // opened is the owner's once he acts in it (SEC-0104).
                    if !for_lisp {
                        self.remote_control_owner_acted();
                    }
                    self.packages_after_command(for_lisp);
                    if self.minibuffer.accepted.is_none() {
                        self.trust_ask_next();
                    }
                    // The command accepted a prompt: what the prompt was for runs now, as a
                    // command of its own, and its outcome is this key's outcome.
                    if let Some((action, answer)) = self.minibuffer.accepted.take() {
                        return self.finish_prompt(action, &answer);
                    }
                }
                if let Some((name, args)) = then_lisp {
                    if self.command_kind(&name) == Some(HandlerKind::Remote) {
                        let advice = self.command_advice(&name);
                        return KeyOutcome::Remote(RemoteInvocation {
                            command: name,
                            args,
                            buffer: self.current,
                            point: self.point() as u64,
                            point_max: self.current().len_chars() as u64,
                            rev: self.current().rev(),
                            focus: self.focus(),
                            prefix_arg,
                            advice,
                            principal: self.acting.clone(),
                            chain: self.acting_chain.clone(),
                        });
                    }
                    let error = WireError::new(
                        crate::eval::NO_LISP,
                        format!(
                            "{} needs the Lisp runtime ({name} is not defined)",
                            invocation.command
                        ),
                    );
                    self.set_message(error.to_string());
                    return KeyOutcome::Failed {
                        command: invocation.command,
                        error,
                    };
                }
                let command = invocation.command;
                match result {
                    Ok(value) => {
                        if outermost {
                            self.last_value = value;
                        }
                        KeyOutcome::Ran { command }
                    }
                    Err(error) => {
                        self.set_message(error.to_string());
                        KeyOutcome::Failed { command, error }
                    }
                }
            }
        }
    }

    /// The value the last native command run to its end returned (model R9): nil for one
    /// whose handler returns none ([`crate::Command::run`]).
    pub fn last_command_value(&self) -> &Value {
        &self.last_value
    }

    /// Have the Lisp command `name` run with `args` once the native command that calls
    /// this has returned: the key's outcome is then that command's invocation, which the
    /// session hands to the Lisp host as if the key had run it. A native command does the
    /// part that needs the core (what is selected, the buffer's file) and Lisp the rest.
    /// Ignored when the native command fails or was run by another command.
    pub(crate) fn then_run_lisp(&mut self, name: &str, args: Vec<Value>) {
        self.then_lisp = Some((name.to_owned(), args));
    }

    /// Whether the command running now was asked for by a Lisp command (`run-command`),
    /// rather than by a key, `M-x` or a prompt the user answered.
    pub(crate) fn running_for_lisp(&self) -> bool {
        matches!(self.active_group, Some(Group::Invoke(_)))
    }

    /// The Lisp invocation a native command runs for now, if one does.
    pub(crate) fn running_invoke(&self) -> Option<InvokeId> {
        match self.active_group {
            Some(Group::Invoke(invoke)) => Some(invoke),
            _ => None,
        }
    }

    /// The Lisp invocation the command being started or run now is for: the one a
    /// `run-command` is starting ([`Editor::run_command_for_invoke`]), or the one a native
    /// command runs for ([`Editor::running_invoke`]).
    pub(crate) fn invoke_now(&self) -> Option<InvokeId> {
        match self.forced_group {
            Some(Group::Invoke(invoke)) => Some(invoke),
            _ => self.running_invoke(),
        }
    }

    /// The Lisp command whose `run-command` runs now.
    pub(crate) fn invoke_caller_name(&self) -> Option<&str> {
        self.invoke_caller.as_deref()
    }

    /// The Lisp package whose command's `run-command` runs now.
    pub(crate) fn invoke_caller_package(&self) -> Option<String> {
        let caller = self.invoke_caller.as_deref()?;
        Some(self.command_package(caller).unwrap_or(caller).to_owned())
    }

    /// The principal of the code that runs now when it is not the owner's (decision 0101):
    /// a package `use-package` fetched or read, whose Lisp command ran the command that
    /// runs, or the remote-control client.
    pub(crate) fn foreign_lisp_caller(&self) -> Option<String> {
        // Every principal but the owner (SEC-0091): a guarded package, whether
        // `use-package`, `--package` or `elisp-package` loaded it, and remote control.
        if let Some(principal) = self.acting.guarded_name() {
            return Some(principal);
        }
        let caller = self.invoke_caller.as_deref()?;
        let package = self.command_package(caller)?;
        self.principal_of_package(package)
    }

    /// Run a command for the Lisp invocation `invoke` (docs/reference/protocol.md §7 `run-command`),
    /// in `buffer`, which must be the current buffer. `caller` is the name and the effect
    /// class of the command that asks: it may run only what its class permits
    /// ([`Effect::permits`]). What a native command edits joins the undo step of `invoke`.
    ///
    /// `Ok(None)`: a native command ran to its end. `Ok(Some(_))`: the command is the Lisp
    /// side's, and the caller dispatches the invocation. `Err(_)`: the command was refused
    /// (nothing ran) or failed.
    pub fn run_command_for_invoke(
        &mut self,
        invoke: InvokeId,
        caller: (&str, Effect),
        buffer: BufferId,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
    ) -> Result<Option<RemoteInvocation>, WireError> {
        self.run_command_for_invoke_as(invoke, caller, buffer, name, prefix_arg, args, false)
    }

    /// [`Editor::run_command_for_invoke`], and with `original` the command's own definition,
    /// without its advice (protocol 13's `run-command` with `original`: what the innermost
    /// advice of a native command runs).
    #[allow(clippy::too_many_arguments)]
    pub fn run_command_for_invoke_as(
        &mut self,
        invoke: InvokeId,
        caller: (&str, Effect),
        buffer: BufferId,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
        original: bool,
    ) -> Result<Option<RemoteInvocation>, WireError> {
        let principal = self.acting.clone();
        self.run_command_for_invoke_by(
            invoke, caller, principal, buffer, name, prefix_arg, args, original,
        )
    }

    /// [`Editor::run_command_for_invoke_as`] for `principal`, the package the code that
    /// asks runs as when it is not the owner (the host knows it: a hook's or a timer's
    /// function, a chain of commands a guarded package began). Without one, the principal is
    /// the package of the command that asks, when that is not the owner's (SEC-0091).
    #[allow(clippy::too_many_arguments)]
    pub fn run_command_for_invoke_by(
        &mut self,
        invoke: InvokeId,
        caller: (&str, Effect),
        principal: crate::principal::Principal,
        buffer: BufferId,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
        original: bool,
    ) -> Result<Option<RemoteInvocation>, WireError> {
        use crate::principal::Principal;
        // `run-mode-body` has no package of its own: the host names the mode's principal.
        let principal = match principal.is_guarded() {
            true => principal,
            false => (caller.0 != crate::major_mode::RUN_MODE_BODY)
                .then(|| self.command_package(caller.0))
                .flatten()
                .and_then(|package| self.principal_of_package(package))
                .map_or(principal, |name| Principal::named(&name)),
        };
        // Remote control's own plumbing answers its client as the owner's code: its `eval`
        // command handing back the value, not the client's code (which runs as remote
        // control, and may not).
        // Its `eval` runs in a runtime of its own whose requests are all remote control's
        // (spec/security/principals.md#R71); the answer is still the plumbing's, and holds
        // only the nonce the core gave that evaluation.
        let plumbing = matches!(
            principal,
            Principal::RemoteControl(_) | Principal::Owner(_) | Principal::Core(_)
        ) && caller.0 == crate::remote_control::REMOTE_EVAL
            && name == crate::remote_control::REMOTE_ANSWER;
        let principal = match plumbing {
            true => Principal::Core(crate::remote_control::REMOTE_CONTROL),
            false => principal,
        };
        let class = self.acting_class;
        let outcome = self.with_principal(principal, |ed| {
            ed.run_command_for_invoke_checked(
                invoke, caller, buffer, name, prefix_arg, args, original,
            )
        });
        self.acting_class = class;
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn run_command_for_invoke_checked(
        &mut self,
        invoke: InvokeId,
        caller: (&str, Effect),
        buffer: BufferId,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
        original: bool,
    ) -> Result<Option<RemoteInvocation>, WireError> {
        // A remote-control client's code (decision 0070) is declared external, for the
        // processes its grants allow; the commands it runs are held to reversible unless
        // the owner granted it external ones.
        let caller = self.remote_control_caller(caller, name, &args)?;
        self.acting_class = Some(caller.1);
        let Some(effect) = self.command(name).map(|spec| spec.effect) else {
            return Err(WireError::new(
                error_kind::UNKNOWN_COMMAND,
                format!("no command {name}"),
            ));
        };
        // Accepting a prompt runs what the prompt was opened for, which can be anything:
        // only a caller that may do anything may accept one.
        let effect = if name == EXIT_MINIBUFFER {
            Effect::External
        } else {
            effect
        };
        if !caller.1.permits(effect) {
            return Err(WireError::new(
                error_kind::EFFECT_DENIED,
                format!(
                    "{} is declared {} and may not run {name}, which is {effect}",
                    caller.0, caller.1
                ),
            ));
        }
        // A command run in the minibuffer edits its input: not while it holds a question
        // only the owner answers (SEC-0069).
        if self
            .minibuffer()
            .is_some_and(|active| active.owner_only() && active.buffer() == buffer)
        {
            return Err(WireError::new(
                error_kind::EFFECT_DENIED,
                format!(
                    "{} may not run {name} in the minibuffer: it holds a question only the \
                     owner answers",
                    caller.0
                ),
            ));
        }
        // Nor, for a principal other than the owner, in a prompt it did not open
        // (spec/security/principals.md#R24).
        self.decide_now(RequestKind::RunInPrompt { name, buffer })?;
        self.buf(buffer)?;
        // Another buffer than the one keys act on is made current for the command, as
        // Emacs's `with-current-buffer` does (decision 0122): a hook's functions run in the
        // hook's buffer, and Lisp's `with-current-buffer` reaches commands too. Not while a
        // prompt is open, whose buffer stays the current one.
        let visit = buffer != self.current;
        if visit && self.minibuffer().is_some() {
            return Err(WireError::new(
                error_kind::NOT_CURRENT,
                format!(
                    "{name} was to run in buffer {buffer}, but a prompt is open in buffer {}",
                    self.current
                ),
            ));
        }
        if self.depth != 0 {
            return Err(WireError::new(
                error_kind::BAD_MESSAGE,
                "run-command inside a native command",
            ));
        }
        let here = self.current;
        if visit {
            self.set_current(buffer);
        }
        self.forced_group = Some(Group::Invoke(invoke));
        if original {
            self.bypass_advice_once(name);
        }
        self.invoke_caller = Some(caller.0.to_owned());
        let outcome = self.run_with(name, prefix_arg, None, args);
        self.invoke_caller = None;
        self.forced_group = None;
        // The buffer keys act on comes back, unless the command went elsewhere itself
        // (`switch-to-buffer`).
        if visit && self.current == buffer && self.buf(here).is_ok() {
            self.set_current(here);
        }
        self.which_key_sync();
        match outcome {
            KeyOutcome::Remote(invocation) => Ok(Some(invocation)),
            KeyOutcome::Failed { error, .. } => Err(error),
            KeyOutcome::Ran { .. } | KeyOutcome::Pending | KeyOutcome::Unbound(_) => Ok(None),
        }
    }

    /// Do what an accepted prompt was for with the string it was answered with. Then the
    /// buffers a preview made for the prompt go, except the one the action left current.
    fn finish_prompt(&mut self, action: PromptAction, answer: &str) -> KeyOutcome {
        // A prompt is the principal's that opened it (SEC-0091): only it accepts it, and
        // what it was opened for runs as it, whoever typed the key.
        let opener = self.minibuffer.accepted_opener.take();
        let opened_chain = std::mem::take(&mut self.minibuffer.accepted_chain);
        if let Err(refusal) = self.decide_now(RequestKind::AcceptPrompt {
            opener: opener.as_ref(),
        }) {
            self.pickers_after_prompt_action();
            self.set_message(refusal.error.to_string());
            return KeyOutcome::Failed {
                command: EXIT_MINIBUFFER.to_owned(),
                error: refusal.error,
            };
        }
        // A guarded opener's prompt acts as it; the owner's (or a question only he
        // answers) as the owner who accepted it (R76).
        // It runs in the chain of the request that opened it, not only as its principal
        // (R88): a prompt P's command opened while it ran for Q is held to Q too.
        let (runs_as, chain) = match opener {
            Some(opener) if opener.is_guarded() => (opener, opened_chain),
            _ => (self.acting.clone(), Vec::new()),
        };
        // Who accepted it, for a file prompt whose pick grants the file (grants-trust R58).
        self.lisp_reads.accepted_by = Some(self.acting.clone());
        let outcome = self.with_chain(runs_as, chain, |ed| ed.run_prompt_action(action, answer));
        self.lisp_reads.accepted_by = None;
        self.minibuffer.accepted_pasted_secret = false;
        self.pickers_after_prompt_action();
        outcome
    }

    /// Whether native command `name`, about to run with `args`, may run now: for the
    /// principal that acts, and, inside a command a Lisp command asked for, as that
    /// command's class permits (`evil-ex` takes the class of what it dispatches).
    fn may_run_native_now(
        &mut self,
        name: &str,
        args: &[Value],
        outermost: bool,
    ) -> Result<(), WireError> {
        self.decide_now(RequestKind::RunNative { name, args })?;
        if !outermost {
            if let (Some(class), Some(effect)) = (
                self.acting_class,
                self.command(name).map(|spec| spec.effect),
            ) {
                if effect == Effect::External && !class.permits(effect) {
                    return Err(WireError::new(
                        error_kind::EFFECT_DENIED,
                        format!(
                            "{name} is external, and the Lisp command that ran the command that runs it is declared {class}"
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    fn run_prompt_action(&mut self, action: PromptAction, answer: &str) -> KeyOutcome {
        let call = match action {
            PromptAction::Command(name) => {
                let args = vec![Value::Str(answer.to_owned())];
                // A remote-control client's key accepted it: held to the client's rules.
                if let Some(outcome) = self.remote_control_prompt_runs(&name, None, &args) {
                    return outcome;
                }
                return self.run_with(&name, None, None, args);
            }
            PromptAction::Call(call) => call,
        };
        // The closure runs the way a native command does: one undo group, and the same
        // bookkeeping afterwards.
        self.keep = Keep::default();
        self.active_group = Some(self.command_group(EXIT_MINIBUFFER));
        self.depth += 1;
        let result = call(self, answer);
        self.depth -= 1;
        self.active_group = None;
        self.end_command();
        self.evil_after_command();
        self.windows_after_command();
        match result {
            Ok(AfterPrompt::Done) => KeyOutcome::Ran {
                command: EXIT_MINIBUFFER.to_owned(),
            },
            Ok(AfterPrompt::Run {
                command,
                prefix_arg,
                args,
            }) => match self.remote_control_prompt_runs(&command, prefix_arg, &args) {
                Some(outcome) => outcome,
                None => self.run_with(&command, prefix_arg, None, args),
            },
            Err(error) => {
                self.set_message(error.to_string());
                KeyOutcome::Failed {
                    command: EXIT_MINIBUFFER.to_owned(),
                    error,
                }
            }
        }
    }

    /// The undo group for a native command that is about to run.
    fn command_group(&mut self, name: &str) -> Group {
        // The held step is the owner's (evil's insert visit, a playback's): another
        // principal's edit gets a step of its own (spec/security/principals.md#R55).
        let others = self.acting.is_guarded();
        if let Some(group) = self.held_group.filter(|_| !others) {
            self.amalgam = None;
            return group;
        }
        if self.amalgamate && name == SELF_INSERT {
            if let Some((group, n)) = self.amalgam.filter(|(_, n)| *n < AMALGAM_LIMIT) {
                self.amalgam = Some((group, n + 1));
                return group;
            }
            let group = self.fresh_group();
            self.amalgam = Some((group, 1));
            return group;
        }
        self.amalgam = None;
        self.fresh_group()
    }

    /// Drop a prefix argument that is being typed.
    pub(crate) fn cancel_prefix(&mut self) {
        if self.prefix.take().is_some() {
            self.set_prefix_layer(false);
        }
    }

    /// Make `buffer` the buffer keys act on. Every change of the current buffer goes through
    /// here (showing a buffer, selecting a window, switching workspace, removing the current
    /// buffer, restoring a session, opening and closing a prompt), so that the evil state and
    /// its keymap layers are those of the buffer now current.
    pub(crate) fn set_current(&mut self, buffer: BufferId) {
        // Keys pending belong to the buffer they were typed in: a change of buffer that is
        // not the keys' own command (a click, a timer, a hook, a prompt opening) ends them,
        // and describe-key's reading (spec/input/keymaps.md#R83, R84). The keys' own
        // command runs with no keys pending.
        if buffer != self.current && (!self.pending.is_empty() || self.describing) {
            self.pending.clear();
            self.keymap_wait = None;
            self.describing = false;
            self.describing_briefly = false;
        }
        self.current = buffer;
        // Each buffer has its own undo history; the prompt swaps in its own itself.
        if Some(buffer) != self.minibuffer_buffer() {
            self.activate_history(self.undo_scope_of(buffer));
        }
        self.evil_enter_buffer(buffer);
    }

    /// Reset the per-command state the finished command did not ask to keep.
    fn end_command(&mut self) {
        // Prefix-argument keys are not a command `last-command` names.
        if !self.keep.prefix {
            self.region_command_end();
        }
        if !self.keep.prefix {
            self.prefix = None;
            self.set_prefix_layer(false);
        }
        if !self.keep.goal_column {
            self.goal_column = None;
        }
        // Nor are they the command between two kills, which still join (Emacs's
        // `prefix-command-preserve-state`).
        if !self.keep.prefix {
            self.last_was_kill = self.keep.kill;
        }
        // A prefix argument's keys (C-u, a count) are not the command after the yank.
        if !self.keep.yank && !self.keep.prefix {
            self.last_yank = None;
        }
    }

    /// [`Editor::end_command`] for what is not a native command (a Lisp command, an unknown
    /// command, an unbound key). These also end a run of typed characters.
    fn end_non_native(&mut self) {
        self.amalgam = None;
        self.end_command();
    }

    // ----- keymaps -------------------------------------------------------------------------

    /// Create a keymap layer with the given precedence (higher wins; `global` is 0, per-buffer
    /// layers are 100). A new layer is enabled nowhere. If the layer exists, only its
    /// precedence changes.
    pub fn define_layer(&mut self, name: &str, precedence: i32) {
        if !self.keymaps.has(name) {
            self.packages.note_layer(name);
        }
        self.keymaps.define(name, precedence);
    }

    pub fn has_layer(&self, name: &str) -> bool {
        self.keymaps.has(name)
    }

    /// How layer `layer` is named to the user: Emacs's name of its keymap where it has one
    /// (decision 0136).
    pub fn layer_display_name(&self, layer: &str) -> String {
        self.keymaps.display_name(layer)
    }

    /// Make `alias` another name of layer `layer` wherever a layer is named (decision
    /// 0125): Emacs's name of a mode's keymap, `dired-mode-map`, for the layer edom calls
    /// `dired`. `ALIAS/normal` is then `LAYER/normal`, and so for every input state.
    pub fn alias_layer(&mut self, alias: &str, layer: &str) {
        self.keymaps.alias(alias, layer);
    }

    /// The layer `name` names: itself, or the layer it is another name of.
    pub fn resolve_layer(&self, name: &str) -> String {
        self.keymaps.resolve(name)
    }

    /// Every other name of a layer, `(alias, layer)`, sorted.
    pub fn layer_aliases(&self) -> Vec<(String, String)> {
        self.keymaps.aliases()
    }

    /// All layers, highest precedence first.
    pub fn layers(&self) -> Vec<LayerInfo> {
        self.keymaps.infos()
    }

    /// Enable or disable a layer in every buffer.
    pub fn set_layer_enabled(&mut self, layer: &str, on: bool) -> Result<(), WireError> {
        self.keymaps.set_everywhere(layer, on)
    }

    /// Enable or disable a layer in one buffer.
    pub fn set_layer_enabled_in(
        &mut self,
        layer: &str,
        buffer: BufferId,
        on: bool,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        self.keymaps.set_in_buffer(layer, buffer, on)
    }

    /// Whether lookup in `buffer` consults `layer`.
    pub fn layer_is_active(&self, layer: &str, buffer: BufferId) -> bool {
        self.keymaps.is_active(layer, buffer)
    }

    /// Bind `key` to `command` in `layer`. The command need not be defined yet.
    pub fn bind_key(&mut self, layer: &str, key: &KeySeq, command: &str) -> Result<(), WireError> {
        self.localleader_wanted(layer)?;
        self.keymaps.bind(layer, key.chords(), command)?;
        self.packages.note_binding(layer, key.chords(), command);
        Ok(())
    }

    /// Like [`Editor::bind_key`] with the key in protocol syntax (`"C-c u"`), or a
    /// remapping (`"<remap> <kill-line>"`, [`KeyTarget`]): [`Editor::remap_command`].
    pub fn bind_key_str(&mut self, layer: &str, key: &str, command: &str) -> Result<(), WireError> {
        match KeyTarget::parse(key)? {
            KeyTarget::Keys(seq) => self.bind_key(layer, &seq, command),
            KeyTarget::Remap(from) => self.remap_command(layer, &from, command),
        }
    }

    /// Remove the binding of exactly `key` in `layer`, written as for
    /// [`Editor::bind_key_str`] (a remapping too). Returns whether there was one. A
    /// package's unbinding is recorded: the binding comes back when it is disabled.
    pub fn unbind_key_str(&mut self, layer: &str, key: &str) -> Result<bool, WireError> {
        match KeyTarget::parse(key)? {
            KeyTarget::Keys(seq) => {
                let was = self.keymaps.lookup_exact(layer, seq.chords());
                let unbound = self.keymaps.unbind(layer, seq.chords())?;
                if let (true, Some(was)) = (unbound, was) {
                    self.packages.note_unbinding(layer, seq.chords(), &was);
                }
                Ok(unbound)
            }
            KeyTarget::Remap(from) => {
                let was = self.keymaps.remap_exact(layer, &from);
                let unbound = self.keymaps.unremap(layer, &from)?;
                if let Some(was) = was {
                    self.packages.note_unremap(layer, &from, &was);
                }
                Ok(unbound)
            }
        }
    }

    /// Make `layer` run `to` wherever a key would run `from` and the layer applies:
    /// Emacs's `(keymap-set MAP "<remap> <from>" 'to)` (decision 0100). `describe-key` says
    /// so; [`Editor::command_remapping`] asks.
    pub fn remap_command(&mut self, layer: &str, from: &str, to: &str) -> Result<(), WireError> {
        self.keymaps.remap(layer, from, to)?;
        self.packages.note_remap(layer, from, to);
        Ok(())
    }

    /// What `command` is remapped to in `buffer`, and the layer that remaps it: Emacs's
    /// `command-remapping`. A remapping applies once.
    pub fn command_remapping(&self, command: &str, buffer: BufferId) -> Option<(String, String)> {
        let focus = self.focus_in(buffer);
        self.keymaps
            .remap_ranked(buffer, command, |layer, active| {
                self.layer_rank(buffer, focus, layer, active)
            })
            .map(|(to, layer)| (to.to_string(), layer.to_owned()))
    }

    /// Bind `key` in `layer` to the layer `keymap`, as a prefix: the keys after it are
    /// looked up in `keymap`'s bindings, as Emacs binds a key to a keymap (decision 0100).
    /// `keymap` need not exist yet: until it does, the key is an empty prefix.
    pub fn bind_keymap(
        &mut self,
        layer: &str,
        key: &KeySeq,
        keymap: &str,
    ) -> Result<(), WireError> {
        self.keymaps.bind_keymap(layer, key.chords(), keymap)?;
        self.packages.note_keymap(layer, key.chords(), keymap);
        Ok(())
    }

    /// [`Editor::bind_keymap`] for the Lisp runtime (`#:bind-keymap`, bind-key's
    /// `:prefix-map`), with a which-key name for the prefix: put back by
    /// [`Editor::forget_lisp`] as the Lisp's bindings are.
    pub fn bind_keymap_from_lisp(
        &mut self,
        layer: &str,
        key: &str,
        keymap: &str,
        label: Option<&str>,
    ) -> Result<(), WireError> {
        let seq: KeySeq = key
            .parse()
            .map_err(|e| WireError::new(error_kind::BAD_KEY, format!("{e}")))?;
        self.keymaps.keep_before_lisp(layer)?;
        self.keymaps.bind_keymap(layer, seq.chords(), keymap)?;
        if let Some(label) = label {
            self.keymaps.set_label(layer, seq.chords(), Some(label))?;
        }
        Ok(())
    }

    /// The layer `key` is bound to in `layer` exactly, if it is a prefix keymap.
    pub fn keymap_of_key(&self, layer: &str, key: &KeySeq) -> Option<String> {
        self.keymaps.keymap_exact(layer, key.chords())
    }

    /// The keys of `layer` bound to layers, `(key, layer)`.
    pub fn layer_keymaps(&self, layer: &str) -> Result<Vec<(KeySeq, String)>, WireError> {
        self.keymaps.layer_keymaps(layer)
    }

    /// The remappings of `layer`, `(from, to)`.
    pub fn layer_remaps(&self, layer: &str) -> Result<Vec<(String, String)>, WireError> {
        self.keymaps.layer_remaps(layer)
    }

    /// Bind `key` to `command` in `layer` for the Lisp runtime (`bind-key`), naming the
    /// binding `label` for which-key if one is given. What the layer held before the
    /// runtime's first change is kept, so [`Editor::forget_lisp`] can put it back.
    pub fn bind_key_from_lisp(
        &mut self,
        layer: &str,
        key: &str,
        command: &str,
        label: Option<&str>,
    ) -> Result<(), WireError> {
        let seq = match KeyTarget::parse(key)? {
            KeyTarget::Keys(seq) => seq,
            KeyTarget::Remap(from) => {
                self.keymaps.keep_before_lisp(layer)?;
                return self.keymaps.remap(layer, &from, command);
            }
        };
        if layer.starts_with("evil-") && !self.evil.installed {
            self.install_evil();
        }
        self.localleader_wanted(layer)?;
        self.keymaps.keep_before_lisp(layer)?;
        // Through a key bound to a layer (the leader under C-c SPC, a mode's localleader
        // map), the binding is made in that layer: it is put back too.
        let place = self.keymaps.place_of(layer, seq.chords());
        self.keymaps.keep_before_lisp(&place)?;
        // A keymap's name (`evil-window-map`) that is no command binds the key to that
        // keymap, as Emacs's keymap-set does with a prefix command (decision 0145).
        if command.ends_with("-map") && self.command(command).is_none() && self.keymaps.has(command)
        {
            self.keymaps.bind_keymap(layer, seq.chords(), command)?;
            if let Some(label) = label {
                self.keymaps.set_label(layer, seq.chords(), Some(label))?;
            }
            return Ok(());
        }
        // A key for a command of a disabled Lisp package waits with the package.
        if self.lisp_keep_binding(layer, seq.chords(), command, label) {
            return Ok(());
        }
        self.keymaps.bind(layer, seq.chords(), command)?;
        if let Some(label) = label {
            self.keymaps.set_label(layer, seq.chords(), Some(label))?;
        }
        Ok(())
    }

    /// Remove the binding of exactly `key` in `layer` for the Lisp runtime (`unbind-key`,
    /// protocol 8), and its which-key name, so that what is under it applies: a lower
    /// layer's binding, or nothing. Returns whether there was a binding. Put back by
    /// [`Editor::forget_lisp`] as bindings are, so `reload-init` without the line binds the
    /// key again.
    pub fn unbind_key_from_lisp(&mut self, layer: &str, key: &str) -> Result<bool, WireError> {
        let seq = match KeyTarget::parse(key)? {
            KeyTarget::Keys(seq) => seq,
            KeyTarget::Remap(from) => {
                self.keymaps.keep_before_lisp(layer)?;
                return self.keymaps.unremap(layer, &from);
            }
        };
        if layer.starts_with("evil-") && !self.evil.installed {
            self.install_evil();
        }
        self.keymaps.keep_before_lisp(layer)?;
        let place = self.keymaps.place_of(layer, seq.chords());
        self.keymaps.keep_before_lisp(&place)?;
        let was = self.keymaps.unbind(layer, seq.chords())?;
        self.keymaps.set_label(layer, seq.chords(), None)?;
        Ok(was)
    }

    /// Name the key sequence `key` of `layer` for which-key, for the Lisp runtime
    /// (`label-key`, protocol 6): a prefix (`SPC b` "Buffer") or a whole binding. `None`
    /// takes the name away. Put back by [`Editor::forget_lisp`] as bindings are.
    pub fn label_key_from_lisp(
        &mut self,
        layer: &str,
        key: &str,
        label: Option<&str>,
    ) -> Result<(), WireError> {
        let seq: KeySeq = key
            .parse()
            .map_err(|e| WireError::new(error_kind::BAD_KEY, format!("{e}")))?;
        if layer.starts_with("evil-") && !self.evil.installed {
            self.install_evil();
        }
        self.localleader_wanted(layer)?;
        self.keymaps.keep_before_lisp(layer)?;
        let place = self.keymaps.place_of(layer, seq.chords());
        self.keymaps.keep_before_lisp(&place)?;
        self.keymaps.set_label(layer, seq.chords(), label)
    }

    /// Forget what the Lisp runtime defined: its commands go, and every keymap layer it
    /// bound keys or named prefixes in is put back as it was before (edom's defaults), so
    /// that the init files can run again without leaving stale keys (`reload-init`,
    /// decision 0035). The settings the init files set are marked, and go back to their
    /// defaults unless the next init files set them again ([`Editor::init_settings_loaded`],
    /// decision 0053). Returns how many commands went.
    pub fn forget_lisp(&mut self) -> usize {
        self.lisp_runtime_gone();
        self.keymaps.revert_lisp();
        self.settings_forget_init();
        self.lisp_settings_forget();
        self.forget_lisp_packages();
        self.forget_lisp_hooks();
        self.forget_lisp_faces();
        self.forget_lisp_modes();
        self.forget_lisp_major_modes();
        self.forget_lisp_advice();
        self.forget_lisp_reads();
        self.progress_forget_lisp();
        self.expression_forget(Some(
            "The Lisp runtime stopped: the expression was not evaluated",
        ));
        self.forget_lisp_timers();
        self.forget_lisp_overlays();
        self.lisp_runs_stop(None);
        self.forget_lisp_functions();
        self.use_packages_forget();
        let before = self.commands.len();
        self.commands
            .retain(|_, command| command.handler.kind() != HandlerKind::Remote);
        let gone = before - self.commands.len();
        for (name, native) in std::mem::take(&mut self.shadowed_natives) {
            self.commands.entry(name).or_insert(native);
        }
        gone
    }

    /// Ask the front end to load the owner's init files again (`reload-init`): the
    /// session that holds the Lisp runtime takes the request with
    /// [`Editor::take_reload_init`].
    pub fn request_reload_init(&mut self) {
        self.reload_init_requested = true;
    }

    /// Whether `reload-init` asked for the init files to be loaded again since the last
    /// call; the request is taken.
    pub fn take_reload_init(&mut self) -> bool {
        std::mem::take(&mut self.reload_init_requested)
    }

    /// Remove the binding of exactly `key` in `layer`. Returns whether there was one.
    pub fn unbind_key(&mut self, layer: &str, key: &KeySeq) -> Result<bool, WireError> {
        self.keymaps.unbind(layer, key.chords())
    }

    /// Every binding of one layer, sorted by key sequence.
    pub fn layer_bindings(&self, layer: &str) -> Result<Vec<(KeySeq, String)>, WireError> {
        self.keymaps.layer_bindings(layer)
    }

    /// Every `(layer, key sequence)` bound to `command`, whether or not the layer is active.
    pub fn where_is(&self, command: &str) -> Vec<(String, KeySeq)> {
        self.keymaps.where_is(command)
    }

    /// Whether `chord`, typed in `buffer` now, would insert itself: it is bound to
    /// `self-insert-command` (or a remap of it), or unbound where text is typed
    /// (spec/input/keymaps.md#R113).
    pub(crate) fn chord_self_inserts(&self, buffer: BufferId, chord: KeyChord) -> bool {
        let keys = [chord];
        match self.resolve(buffer, &keys) {
            Resolved::Command { command, .. } => {
                command == SELF_INSERT
                    || matches!(
                        self.lookup(buffer, &keys),
                        Lookup::Command { remapped_from: Some((from, _)), .. } if &**from == SELF_INSERT
                    )
            }
            Resolved::Unbound => self.inserts_text() && self_inserts(&keys),
            Resolved::Prefix => false,
        }
    }

    /// What `key` would run in the current buffer, the layer that binds it and the command's
    /// metadata. `None` for unbound keys and for prefixes.
    pub fn describe_key(&self, key: &KeySeq) -> Option<KeyDescription> {
        self.describe_key_in(self.current, key)
    }

    /// [`Editor::describe_key`] for another buffer.
    pub fn describe_key_in(&self, buffer: BufferId, key: &KeySeq) -> Option<KeyDescription> {
        let (command, layer) = match self.resolve(buffer, key.chords()) {
            Resolved::Command { command, layer, .. } => (command, layer),
            Resolved::Unbound if self.inserts_text() && self_inserts(key.chords()) => {
                let command = self
                    .command_remapping(SELF_INSERT, buffer)
                    .map_or_else(|| SELF_INSERT.to_owned(), |(to, _)| to);
                (command, DEFAULT_LAYER.to_owned())
            }
            Resolved::Unbound if self.which_key_help(buffer, key.chords()) => {
                (WHICH_KEY_SHOW.to_owned(), HELP_LAYER.to_owned())
            }
            Resolved::Prefix | Resolved::Unbound => return None,
        };
        let remapped_from = match self.lookup(buffer, key.chords()) {
            Lookup::Command {
                remapped_from: Some((from, by)),
                ..
            } => Some((from.to_string(), self.layer_display_name(by))),
            _ => None,
        };
        Some(KeyDescription {
            key: key.clone(),
            keymap: self.layer_display_name(&layer),
            layer,
            remapped_from,
            spec: self.command(&command).cloned(),
            package: self.command_package(&command).map(str::to_owned),
            command,
        })
    }

    /// What each active layer of the current buffer binds `key` to, highest precedence first.
    /// The first entry is the one that takes effect; the rest are shadowed by it. The
    /// self-insert fallback appears last, in the pseudo-layer `default`.
    pub fn key_bindings(&self, key: &KeySeq) -> Vec<KeyBinding> {
        self.key_bindings_in(self.current, key)
    }

    /// [`Editor::key_bindings`] for another buffer.
    pub fn key_bindings_in(&self, buffer: BufferId, key: &KeySeq) -> Vec<KeyBinding> {
        if self.transient_has_keys(buffer) {
            let target = match self.transient_lookup(buffer, key.chords()) {
                Lookup::Command { command, .. } => BindingTarget::Command(command.to_string()),
                Lookup::Prefix => BindingTarget::Prefix,
                Lookup::Unbound => return Vec::new(),
            };
            return vec![KeyBinding {
                layer: crate::transient::TRANSIENT_LAYER.to_owned(),
                precedence: crate::focus::NODE_PRECEDENCE + 50,
                target,
            }];
        }
        if self.web_extension_popup_has_keys() && buffer == self.current_buffer() {
            return self.web_extension_popup_bindings(buffer, key.chords());
        }
        if self.web_has_keys(buffer) {
            return self.web_key_bindings(buffer, key.chords());
        }
        if self.terminal_has_keys(buffer) {
            return self.terminal_key_bindings(buffer, key.chords());
        }
        let focus = self.focus_in(buffer);
        let mut bindings = self
            .keymaps
            .bindings(buffer, key.chords(), |layer, active| {
                self.layer_rank(buffer, focus, layer, active)
            });
        if self.inserts_text() && self_inserts(key.chords()) {
            bindings.push(KeyBinding {
                layer: DEFAULT_LAYER.to_owned(),
                precedence: i32::MIN,
                target: BindingTarget::Command(SELF_INSERT.to_owned()),
            });
        } else if bindings.is_empty() && self.which_key_help(buffer, key.chords()) {
            bindings.push(KeyBinding {
                layer: HELP_LAYER.to_owned(),
                precedence: i32::MIN,
                target: BindingTarget::Command(WHICH_KEY_SHOW.to_owned()),
            });
        }
        bindings
    }

    /// Keys typed so far that form an incomplete sequence.
    pub fn pending_keys(&self) -> &[KeyChord] {
        &self.pending
    }

    /// The prefix argument typed so far, which the next command will receive.
    pub fn prefix_arg(&self) -> Option<i64> {
        self.prefix.map(PrefixArg::value)
    }

    /// Whether the prefix argument is `C-u` typed once and nothing else: what Emacs's raw
    /// `(4)` is, which a few commands tell from `4` (`C-u C-x (` appends to the last
    /// keyboard macro, `C-u C-x C-k C-i` inserts the counter's previous value).
    /// Whether a prefix argument or count is being typed (`C-u`, digits).
    pub(crate) fn prefix_pending(&self) -> bool {
        self.prefix.is_some()
    }

    pub(crate) fn prefix_is_universal_alone(&self) -> bool {
        self.prefix
            .is_some_and(|p| p.universal == 1 && p.digits.is_none() && !p.negative)
    }

    /// How `keys` resolve in `buffer`: by plain keymap lookup, or, in evil normal state, as an
    /// operator key followed by what the operator-pending layers bind (`d w`, `d i w`).
    pub(crate) fn resolve(&self, buffer: BufferId, keys: &[KeyChord]) -> Resolved {
        if let Some(resolved) = self.evil_resolve_char_argument(buffer, keys) {
            return resolved;
        }
        // A layer that binds the first keys to a command takes them before the rest is
        // typed, whatever a layer below binds the whole sequence to: in evil's normal state
        // `C-h` selects a window, so `C-h k` cannot be typed there.
        let cut_short = (1..keys.len())
            .any(|n| matches!(self.lookup(buffer, &keys[..n]), Lookup::Command { .. }));
        let found = if cut_short {
            Lookup::Unbound
        } else {
            self.lookup(buffer, keys)
        };
        match found {
            Lookup::Command { command, layer, .. } => Resolved::Command {
                command: command.to_string(),
                layer: layer.to_owned(),
                operator: None,
            },
            Lookup::Prefix => Resolved::Prefix,
            Lookup::Unbound => self
                .evil_resolve_after_operator(buffer, keys)
                .unwrap_or(Resolved::Unbound),
        }
    }

    /// Whether lookup in `buffer` at `focus` consults `layer`, and its rank among the layers
    /// of its precedence (the least wins): for a context layer of a node between the focus
    /// and the root ([`crate::focus`]), how far out that node is; for an enabled layer, a
    /// rank further out than any node, where the layers of `buffer`'s major mode and the
    /// modes it derives from come after every other enabled layer, the mode's own first,
    /// then its parent's, and so on (Emacs's keymap parents), whatever the order in which
    /// the layers were defined.
    pub(crate) fn layer_rank(
        &self,
        buffer: BufferId,
        focus: NodeId,
        layer: &str,
        active: bool,
    ) -> Option<usize> {
        if active {
            // A layer enabled in a buffer whose name ends in an input state (`agda/normal`)
            // applies only in that state, as the context layers of nodes do.
            if let Some((_, state)) = layer.rsplit_once('/') {
                if crate::focus::INPUT_STATES.contains(&state) && state != self.input_state() {
                    return None;
                }
            }
            Some(match self.mode_layer_distance(buffer, layer) {
                Some(distance) => MODE_LAYER_DEPTH.saturating_add(distance),
                None => ENABLED_LAYER_DEPTH,
            })
        } else {
            self.context_depth(focus, layer)
        }
    }

    /// Keymap lookup for `buffer`: the layers enabled there and the layers the nodes from
    /// its focus to the root bring.
    pub(crate) fn lookup(&self, buffer: BufferId, keys: &[KeyChord]) -> Lookup<'_> {
        if self.transient_has_keys(buffer) {
            return self.transient_lookup(buffer, keys);
        }
        if self.web_extension_popup_has_keys() && buffer == self.current_buffer() {
            return self.web_extension_popup_lookup(buffer, keys);
        }
        if self.web_has_keys(buffer) {
            return self.web_lookup(buffer, keys);
        }
        if self.terminal_has_keys(buffer) {
            return self.terminal_lookup(buffer, keys);
        }
        let focus = self.focus_in(buffer);
        // In a question only the owner answers, or a secret, no guarded package's layer
        // takes part: the keys typed are the owner's (spec/input/keymaps.md#R98).
        let owners_keys = self
            .minibuffer()
            .is_some_and(|m| m.buffer() == buffer && (m.owner_only() || m.is_secret()));
        self.keymaps.lookup_ranked(buffer, keys, |layer, active| {
            if owners_keys && self.layer_is_guarded(layer) {
                return None;
            }
            self.layer_rank(buffer, focus, layer, active)
        })
    }

    /// Feed one key chord of `principal`'s through keymap lookup and run what it
    /// completes: the front end's keys are the owner's ([`Editor::handle_key`]); a key
    /// remote control feeds is its; a key read again is its reader's, replayed
    /// (spec/security/grants-trust.md#R48).
    pub fn handle_key_as(
        &mut self,
        principal: crate::principal::Principal,
        chord: KeyChord,
    ) -> KeyOutcome {
        self.with_principal(principal, |ed| ed.handle_key_now_as(chord))
    }

    /// A key read again by edom for whoever acts now (a macro's playback, `.`, `:normal`):
    /// theirs, and not typed now (R81).
    pub(crate) fn replay_key(&mut self, chord: KeyChord) -> KeyOutcome {
        let again = self.acting.replayed();
        self.handle_key_as(again, chord)
    }

    fn handle_key_now_as(&mut self, chord: KeyChord) -> KeyOutcome {
        self.timers_note_input();
        if self.typed_ahead_of_question() {
            // The delay starts again at each key typed ahead of it: only once the owner has
            // typed nothing for the delay is a key taken as his answer, so that a page that
            // sees his typing cannot time a question just before an expected `y RET`
            // (spec/web/browser-security.md#R92).
            let read = self
                .acting
                .owner_proof()
                .and_then(crate::principal::OwnerProof::read_at)
                .unwrap_or_else(self.monotonic);
            self.question_typed_ahead_at(read);
            let owner_only = self.minibuffer().is_some_and(|m| m.owner_only());
            self.set_message(if owner_only {
                "A question only you answer just appeared: keys typed as it appeared are ignored"
            } else {
                "A prompt you did not ask for just appeared: keys typed as it appeared are ignored"
            });
            return KeyOutcome::Ran {
                command: TYPED_AHEAD.to_owned(),
            };
        }
        // Recorded into a keyboard macro being defined, held while one plays
        // ([`crate::kmacro`]).
        self.kmacro_key(chord, |ed| {
            // Remote control's keys are not the owner's (spec/platform/remote-control.md#R123).
            let owners = ed.acting.is_owner();
            let was = ed.set_owner_key_effect(owners);
            let outcome = ed.handle_key_now(chord);
            ed.owner_key = was;
            outcome
        })
    }

    fn handle_key_now(&mut self, chord: KeyChord) -> KeyOutcome {
        self.web_key_pressed(chord);
        self.terminal_key_pressed(self.current);
        self.input_method_before_key(chord);
        let outcome = if self.evil.enabled() {
            self.evil_before_key(chord);
            let outcome = self.dispatch_key(chord);
            self.evil_after_key(chord, &outcome);
            outcome
        } else {
            self.dispatch_key(chord)
        };
        self.which_key_sync();
        outcome
    }

    fn dispatch_key(&mut self, chord: KeyChord) -> KeyOutcome {
        // Pending keys are one principal's: a remote-control client's `C-x` never completes
        // with a key the owner types, nor the owner's with the client's
        // (spec/security/principals.md#R49).
        let who = self.acting.clone();
        if !self
            .pending_principal
            .as_ref()
            .is_some_and(|p| p.same_party(&who))
        {
            if !self.pending.is_empty() || self.keymap_wait.is_some() {
                self.pending.clear();
                self.keymap_wait = None;
            }
            self.pending_principal = Some(who);
        }
        if let Some(outcome) = self.keymap_wait_key(chord) {
            return outcome;
        }
        // A command reading a character, a query-replace's answer (decisions 0140, 0144).
        if self.pending.is_empty() && !self.describing && self.reading_key() {
            if let Some(outcome) = self.readers_key(chord) {
                return outcome;
            }
        }
        if self.pending.is_empty() && !self.describing && self.evil_reads_char(chord) {
            let prefix_arg = self.prefix_arg();
            return self.run(crate::evil::CHAR_ARGUMENT, prefix_arg, Some(chord));
        }
        self.pending.push(chord);
        if self.pending.len() > PENDING_MAX {
            // A sequence longer than any binding may be (spec/input/keymaps.md#R78).
            let keys = self.take_pending();
            self.describing = false;
            self.keep = Keep::default();
            self.set_message(format!("{keys} is undefined"));
            return KeyOutcome::Unbound(keys);
        }
        if self.describing {
            match self.resolve(self.current, &self.pending) {
                Resolved::Prefix => return KeyOutcome::Pending,
                // An operator reads on: describe what the keys after it do.
                Resolved::Command {
                    command,
                    layer,
                    operator: None,
                } if self.evil_starts_operator(&command, &layer) => return KeyOutcome::Pending,
                _ => {}
            }
        }
        let command: Option<Arc<str>> = match self.lookup(self.current, &self.pending) {
            Lookup::Prefix => {
                if !self.describing {
                    self.keymap_wanted();
                }
                return KeyOutcome::Pending;
            }
            Lookup::Command { command, .. } => Some(command.clone()),
            Lookup::Unbound if self.inserts_text() && self_inserts(&self.pending) => {
                match self.command_remapping(SELF_INSERT, self.current) {
                    Some((to, _)) => Some(Arc::from(to)),
                    None => Some(self.self_insert.clone()),
                }
            }
            Lookup::Unbound => None,
        };
        if self.describing {
            let keys = self.take_pending();
            self.describing = false;
            let briefly = std::mem::take(&mut self.describing_briefly);
            let page = (!briefly).then(|| self.describe_key_page(&keys)).flatten();
            match page {
                // C-h k: *Help* (decision 0055).
                Some(page) => {
                    self.message = None;
                    let first = page.text().lines().next().unwrap_or("").to_owned();
                    if self.show_help(page).is_err() {
                        self.set_message(first);
                    }
                }
                // C-h c, and a key that runs nothing: one line.
                None => {
                    let line = match self.describe_key(&keys) {
                        Some(d) if briefly => format!("{keys} runs the command {}", d.command),
                        _ => self.describe_message(&keys),
                    };
                    self.set_message(line);
                }
            }
            return KeyOutcome::Ran {
                command: if briefly {
                    "describe-key-briefly"
                } else {
                    "describe-key"
                }
                .to_owned(),
            };
        }
        match command {
            Some(name) => {
                self.transient_note_keys(&self.pending.clone());
                self.pending.clear();
                let prefix_arg = self.prefix_arg();
                self.run(&name, prefix_arg, Some(chord))
            }
            // C-h after a prefix that does not bind it shows what the prefix binds. The
            // sequence goes on as if C-h had not been typed.
            None if self.which_key_help_pending() => {
                self.pending.pop();
                self.evil_forget_key();
                self.run(WHICH_KEY_SHOW, None, Some(chord))
            }
            None => {
                let keys = self.take_pending();
                self.keep = Keep::default();
                self.end_non_native();
                self.set_message(format!("{keys} is undefined"));
                KeyOutcome::Unbound(keys)
            }
        }
    }

    /// The keys typed went to a key bound to a layer that does not exist: if a package
    /// brings it, start loading the package and keep the keys typed until it has loaded
    /// ([`Editor::keymap_arrived`]), as Emacs's use-package reads the key again after
    /// loading the package of a `:bind-keymap`.
    fn keymap_wanted(&mut self) {
        let focus = self.focus_in(self.current);
        let Some(layer) = self
            .keymaps
            .missing_keymap(self.current, &self.pending, |layer, active| {
                self.layer_rank(self.current, focus, layer, active)
            })
            .map(str::to_owned)
        else {
            return;
        };
        let keys = KeySeq::new(self.pending.clone()).expect("at least one chord");
        let Some((package, coming)) = self.use_package_keymap_wanted(&layer, &keys) else {
            return;
        };
        // Its trust is asked about first: the question takes the keys from here.
        if !coming || self.minibuffer().is_some() {
            self.pending.clear();
            return;
        }
        self.keymap_wait = Some(KeymapWait {
            layer,
            package,
            principal: self.acting.clone(),
            chain: self.acting_chain.clone(),
        });
    }

    /// While keys wait for a prefix keymap: keep `chord` with them, or, for `C-g` or once a
    /// question has opened, stop waiting. `None` when nothing waits or it stopped and the
    /// key is to be read as usual.
    fn keymap_wait_key(&mut self, chord: KeyChord) -> Option<KeyOutcome> {
        self.keymap_wait.as_ref()?;
        if chord == KeyChord::ctrl('g') {
            self.keymap_wait = None;
            self.pending.clear();
            return Some(self.run("keyboard-quit", None, Some(chord)));
        }
        if self.minibuffer().is_some() {
            self.keymap_wait = None;
            self.pending.clear();
            return None;
        }
        self.pending.push(chord);
        if self.pending.len() > PENDING_MAX {
            // The wait holds no more keys than a binding may have (R78).
            self.keymap_wait = None;
            let keys = self.take_pending();
            self.set_message(format!("{keys} is undefined"));
            return Some(KeyOutcome::Unbound(keys));
        }
        Some(KeyOutcome::Pending)
    }

    /// The Lisp runtime is gone or starts again (it died, `reload-init`, a restart): keys
    /// waiting for a prefix keymap one of its packages was to bring are dropped, since the
    /// load can no longer report (spec/input/keymaps.md#R85), and a prompt it opened is
    /// withdrawn (spec/input/minibuffer.md#R74).
    pub fn lisp_runtime_gone(&mut self) {
        if self.keymap_wait.take().is_some() {
            self.pending.clear();
        }
        self.forget_lisp_reads();
        self.expression_runtime_gone();
    }

    /// [`Editor::lisp_runtime_gone`] for the owner's runtime while another runtime (the
    /// sandbox) goes on: only the prompts and answers of requests below `end` go
    /// (spec/security/broker.md#R73).
    pub fn lisp_runtime_gone_below(&mut self, end: u64) {
        if self.keymap_wait.take().is_some() {
            self.pending.clear();
        }
        self.lisp_reads_gone_below(end);
        self.expression_runtime_gone();
    }

    /// Package `package` has loaded, or failed to (`ok`): keys waiting for a prefix keymap
    /// it brings are to be read again ([`Editor::take_replay_keys`]), now that the layer
    /// is there.
    pub(crate) fn keymap_arrived(&mut self, package: &str, ok: bool) {
        let Some(wait) = self.keymap_wait.take_if(|wait| wait.package == package) else {
            return;
        };
        let keys = std::mem::take(&mut self.pending);
        if !ok {
            return;
        }
        // Another principal's keys are dropped, not typed again as the owner's (R49).
        if wait.principal.is_guarded() || !wait.chain.is_empty() {
            let whose = match wait.principal.is_guarded() {
                true => wait.principal.label(),
                false => wait.chain.join(", "),
            };
            self.set_message(format!(
                "keys {} typed while package {package} loaded are not read again",
                crate::unicode::shown_name(&whose, 80)
            ));
            return;
        }
        if !self.keymaps.has(&wait.layer) {
            self.set_message(format!(
                "package {package} has loaded but made no keymap {}",
                wait.layer
            ));
            return;
        }
        // The owner's, read again: no longer typed now (R81, grants-trust R48).
        let again = wait.principal.replayed();
        self.replay_keys
            .extend(keys.into_iter().map(|key| (key, again.clone())));
    }

    /// Keys to read again, as if typed now, each with whose it is (read again): those
    /// that waited for a prefix keymap whose package has loaded. The front end (the
    /// session) feeds them through its key path as that principal's
    /// ([`Editor::handle_key_as`]), which runs Lisp commands too. The keys are taken.
    pub fn take_replay_keys(&mut self) -> Vec<(KeyChord, crate::principal::Principal)> {
        std::mem::take(&mut self.replay_keys)
    }

    /// Say that work edom queued earlier runs now (`on`), and return what was said
    /// before: a use-package lazy call, keys read again once a package's keymap arrived.
    /// Nothing it runs counts as a command the owner chose: it ends no remote-control hold
    /// (spec/platform/remote-control.md#R114).
    pub fn set_running_deferred(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.running_deferred, on)
    }

    fn take_pending(&mut self) -> KeySeq {
        let keys = KeySeq::new(self.pending.clone()).expect("at least one chord");
        self.pending.clear();
        keys
    }

    pub(crate) fn describe_message(&self, keys: &KeySeq) -> String {
        let Some(description) = self.describe_key(keys) else {
            return format!("{keys} is undefined");
        };
        let mut message = description.to_string();
        if let Some(doc) = description.spec.as_ref().map(|s| s.doc.as_str()) {
            if !doc.is_empty() {
                message.push_str(". ");
                message.push_str(doc);
            }
        }
        if let Resolved::Command {
            operator: Some(operator),
            ..
        } = self.resolve(self.current, keys.chords())
        {
            message.push_str(&format!(" Completes the operator {operator}"));
            if let Some(spec) = self.command(operator) {
                message.push_str(&format!(" (effect: {})", spec.effect));
            }
            message.push('.');
        }
        for shadowed in self.key_bindings(keys).iter().skip(1) {
            let what = match &shadowed.target {
                BindingTarget::Command(command) => command.as_str(),
                BindingTarget::Prefix => "a prefix",
            };
            message.push_str(&format!(
                " Shadows {what} in {}.",
                self.layer_display_name(&shadowed.layer)
            ));
        }
        message
    }

    fn set_prefix_layer(&mut self, on: bool) {
        if self.prefix_layer_on != on {
            self.prefix_layer_on = on;
            self.keymaps
                .set_everywhere(UNIVERSAL_ARGUMENT_LAYER, on)
                .expect("predefined layer");
        }
    }

    // ----- transactions --------------------------------------------------------------------

    pub(crate) fn fresh_group(&mut self) -> Group {
        self.next_group += 1;
        Group::Local(self.next_group)
    }

    /// Apply a batch atomically as one transaction (docs/reference/protocol.md §7 `ops`). Transactions
    /// sharing an `invoke` id, and all edits made by one native command, form one undo step.
    /// Returns the buffer's new revision.
    pub fn apply_ops(
        &mut self,
        buffer: BufferId,
        ops: &[Op],
        source: TxnSource,
        invoke: Option<InvokeId>,
    ) -> Result<u64, WireError> {
        let logged = self.log.len();
        let result = self
            .edit(buffer, source, invoke, |rec| {
                ops.iter().try_for_each(|op| rec.op(op))
            })
            .map(|((), rev)| rev);
        // A Lisp command's edit deactivates the mark, as an edit by a key does.
        if self.depth == 0 && invoke.is_some() && self.log.len() > logged {
            self.region_after_lisp_edit(buffer);
        }
        if self.depth == 0 {
            self.windows_after_command();
            self.minibuffer_refresh();
            self.packages_after_command(source == TxnSource::Lisp);
        }
        result
    }

    /// Run `f` against `buffer` as one transaction. If `f` fails, everything it did is rolled
    /// back and nothing is logged.
    pub fn edit<R>(
        &mut self,
        buffer: BufferId,
        source: TxnSource,
        invoke: Option<InvokeId>,
        f: impl FnOnce(&mut Recorder<'_>) -> Result<R, WireError>,
    ) -> Result<(R, u64), WireError> {
        self.refuse_others_edit(buffer)?;
        self.edit_group_note(buffer);
        let input = self.minibuffer_buffer() == Some(buffer);
        let buf = self
            .tree
            .buffer_mut(buffer)
            .ok_or_else(|| unknown_buffer(buffer))?;
        let before = buf.rope().len_bytes();
        let mut rec = Recorder::new(buf);
        match f(&mut rec) {
            // The minibuffer's input is at most 64 KiB (spec/input/minibuffer.md#R81).
            Ok(_)
                if input
                    && rec.buffer().rope().len_bytes() > crate::minibuffer::INPUT_MAX
                    && rec.buffer().rope().len_bytes() > before =>
            {
                rec.rollback();
                Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    "the minibuffer's input is at most 64 KiB",
                ))
            }
            Ok(value) => {
                let (changes, point_before) = rec.finish();
                Ok((
                    value,
                    self.commit(buffer, source, invoke, changes, point_before),
                ))
            }
            Err(error) => {
                rec.rollback();
                Err(error)
            }
        }
    }

    /// Hold the native command `name`, which has just returned, to its class: a text edit
    /// it logged itself (since `log_start`, not in a Lisp invoke's batch, not by a command
    /// it ran, not an undo or redo) when it is declared `pure` or `local`, which leave the
    /// undo log alone, is recorded in [`Editor::effect_violations`]. The handler's edits
    /// stay; the check is how a wrong declaration is found (spec/input/commands.md R73).
    fn check_native_effect(&mut self, name: &str, log_start: usize) {
        let nested = self.effect_frames.pop().unwrap_or(0);
        let edits: Vec<BufferId> = self.log[log_start.min(self.log.len())..]
            .iter()
            .filter(|t| t.invoke.is_none() && matches!(t.kind, TxnKind::Edit))
            .filter(|t| t.changes.iter().any(|c| !c.is_tree_change()))
            .map(|t| t.buffer)
            .collect();
        if let Some(parent) = self.effect_frames.last_mut() {
            *parent += edits.len();
        }
        if edits.len() <= nested {
            return;
        }
        let Some(effect) = self.commands.get(name).map(|c| c.spec.effect) else {
            return;
        };
        if !matches!(effect, Effect::Pure | Effect::Local) {
            return;
        }
        let buffer = edits[edits.len() - 1];
        self.effect_violations.push(format!(
            "{name} is declared {} and edited buffer {buffer}",
            effect.as_str()
        ));
    }

    /// The native commands that logged a text edit their effect class does not allow, one
    /// line each (`NAME is declared pure and edited buffer B`), oldest first: a command
    /// declared `pure` or `local` changes nothing undo would restore (spec/input/commands.md
    /// R73). Tests assert it is empty.
    pub fn effect_violations(&self) -> &[String] {
        &self.effect_violations
    }

    /// Give an applied batch its revision and, if it changed content, its place in the log and
    /// the undo tree. Batches that only move point are not logged (effect class `local`).
    fn commit(
        &mut self,
        buffer: BufferId,
        source: TxnSource,
        invoke: Option<InvokeId>,
        changes: Vec<Change>,
        point_before: usize,
    ) -> u64 {
        let buf = self.tree.buffer_mut(buffer).expect("just edited");
        let rev = buf.bump_rev();
        if changes.is_empty() {
            return rev;
        }
        let point_after = buf.point();
        self.evil_note_change(buffer, &changes);
        let group = match (invoke, self.active_group) {
            (Some(id), _) => Group::Invoke(id),
            (None, Some(group)) => group,
            (None, None) => self.fresh_group(),
        };
        let id = self.log.len();
        self.tree.note_text(buffer);
        let buf = self.tree.buffer_mut(buffer).expect("just edited");
        self.state_before.push(buf.content_state.replace(id));
        let text_changes = changes.len();
        self.log.push(Transaction {
            id,
            buffer,
            rev,
            source,
            invoke,
            kind: TxnKind::Edit,
            changes,
            point_before,
            point_after,
        });
        self.record_step(buffer, group, id);
        // Inline text of a rendered document: the document's projection follows.
        if !self.tree.is_buffer(buffer) {
            self.sync_rendered_around(buffer);
        }
        self.note_summary(buffer, source, ChangeKind::Edit, text_changes, Vec::new());
        rev
    }

    /// Put logged transaction `id` into the undo history that `anchor` belongs to: the
    /// history of its buffer (docs/design/decisions/undo-tree.md, UT-0003), which is the active one
    /// unless something edited another buffer. While a prompt is open an edit of the buffer
    /// below goes to that buffer's history, which the prompt set aside. The minibuffer's
    /// edits go to whatever history is active (its own, while it prompts).
    pub(crate) fn record_step(&mut self, anchor: NodeId, group: Group, id: TxnId) {
        let now = self.now();
        if Some(anchor) == self.minibuffer_buffer() {
            self.history.record(group, id, now);
            self.undo_count(None, id);
            return;
        }
        let scope = self.undo_scope_of(anchor);
        self.scope_history_mut(scope).record(group, id, now);
        // Within undo-strong-limit (decision 0155).
        self.undo_count(Some(scope), id);
    }

    /// The editor's clock: seconds since the Unix epoch. Undo steps are stamped with it.
    pub fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Read the time from `clock` from now on instead of the system's clock (for tests).
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
    }

    /// Time questions by `clock` instead of [`std::time::Instant::now`] (for tests).
    pub fn set_monotonic_clock(&mut self, clock: fn() -> std::time::Instant) {
        self.monotonic = clock;
    }

    /// Ignore keys for `delay` after a question only the owner answers appears (a grant,
    /// trust, a package's trust, remote control's question), so that keys typed for what
    /// was there before cannot answer it (SEC-0086). Off (zero) until set: the app sets
    /// [`QUESTION_DELAY`] when it opens a window the owner sees; headless runs type no
    /// keys ahead of a question.
    pub fn set_question_delay(&mut self, delay: std::time::Duration) {
        self.question_delay = delay;
    }

    /// Say whether what runs now is the direct effect of the owner's key: the host sets it
    /// around a key's dispatch and the Lisp command it hands to the runtime, and the prompts
    /// that command answers going on ([`Editor::handle_key`] sets it for its own dispatch).
    /// A prompt that opens while it is off ignores keys typed as it appears, as an owner-only
    /// question does (spec/input/minibuffer.md#R76). Returns what it was.
    pub fn set_owner_key_effect(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.owner_key, on)
    }

    /// Whether what runs now is the direct effect of the owner's key: a connection to a
    /// host it makes may ask ssh's questions (spec/platform/remote-files.md#R15). Never
    /// while another principal's request is served, whatever key began it: a guarded
    /// package's command the owner's key ran is the package's (spec/security/
    /// principals.md#R90).
    pub fn owner_key_effect(&self) -> bool {
        self.owner_key && !self.acting.is_guarded()
    }

    /// Whether the session is not one the owner sees (Emacs's `noninteractive`): true in a
    /// new editor (tests, benches, scripted runs), false in the app. Packages read it for
    /// what only the owner's session does (starting language servers, finding programs
    /// outside `PATH`, fetching ahead).
    pub fn noninteractive(&self) -> bool {
        self.noninteractive
    }

    /// Say whether the session is one the owner sees. The front end says so before it
    /// registers its packages, which read it as they are enabled.
    pub fn set_noninteractive(&mut self, noninteractive: bool) {
        self.noninteractive = noninteractive;
    }

    /// Where this session keeps what it remembers (Emacs's `user-emacs-directory`), if it
    /// keeps anything: a package's file goes there unless its setting names another
    /// (the bookmarks, jinx's words).
    pub fn user_data_dir(&self) -> Option<&std::path::Path> {
        self.user_data_dir.as_deref()
    }

    /// Keep this session's files in `dir` (`None`: in memory). The front end says so
    /// before it registers its packages.
    pub fn set_user_data_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.user_data_dir = dir;
        // A package's `(file #:data ...)` power follows it (decision 0187).
        self.refresh_all_powers();
    }

    /// The init files have loaded (or there are none): run `after-init-hook`, once.
    pub fn run_after_init(&mut self) {
        if std::mem::replace(&mut self.init_done, true) {
            return;
        }
        self.run_hook::<crate::package::event::AfterInit>(Vec::new(), |ed, f| f(ed));
    }

    /// Whether `after-init-hook` has run: a package enabled later does at once what it
    /// would have done then.
    pub fn init_done(&self) -> bool {
        self.init_done
    }

    /// Whether a key now would be typed ahead of the question the minibuffer shows: an
    /// owner-only one, or one the owner's key did not open (R76). Timed by when the front
    /// end read the key, which its proof keeps (a key held in a macro's typeahead or
    /// behind a stall keeps it), else now (spec/security/principals.md#R89).
    fn typed_ahead_of_question(&self) -> bool {
        let read = self
            .acting
            .owner_proof()
            .and_then(crate::principal::OwnerProof::read_at)
            .unwrap_or_else(self.monotonic);
        self.minibuffer().is_some_and(|active| {
            // Off while the delay is zero (a new editor, R27).
            active.guards_typed_ahead()
                && !self.question_delay.is_zero()
                && read < active.seen_at() + self.question_delay
        })
    }

    /// [`Editor::query`] for a caller that can lend the editor mutably: a text projection
    /// built to answer `text` is kept and reused while the subtree does not change.
    pub fn query_mut(&mut self, buffer: BufferId, query: &Query) -> Result<Value, WireError> {
        if let Err(refusal) = self.decide_now(RequestKind::Query { buffer, query }) {
            // The owner is asked about that site, between commands (R29).
            if let Some(grant) = refusal.ask {
                let who = format!("Lisp package {}", grant.package);
                self.ask_for_grant(grant, who);
            }
            return Err(refusal.error);
        }
        if let Query::Text { node } = query {
            if self.tree.node(*node).is_some() {
                return Ok(Value::Str(self.projection(*node).text().to_owned()));
            }
        }
        self.answer_query(buffer, query)
    }

    /// Answer a protocol query (docs/reference/protocol.md §7 `query`) for the request
    /// served now, as [`Editor::decide`] allows it.
    pub fn query(&mut self, buffer: BufferId, query: &Query) -> Result<Value, WireError> {
        self.decide_now(RequestKind::Query { buffer, query })?;
        self.answer_query(buffer, query)
    }

    /// Answer a query [`Editor::decide`] allowed.
    fn answer_query(&self, buffer: BufferId, query: &Query) -> Result<Value, WireError> {
        if !matches!(
            query,
            Query::BufferSubstring { .. }
                | Query::Point
                | Query::PointMax
                | Query::CharAfter { .. }
        ) {
            return self.query_tree(buffer, query);
        }
        let buf = self.buf(buffer)?;
        let int = |n: usize| Value::Int(n as i64);
        match query {
            Query::BufferSubstring { start, end } => buf
                .substring(wire_pos(*start), wire_pos(*end))
                .map(Value::Str),
            Query::Point => Ok(int(buf.point())),
            Query::PointMax => Ok(int(buf.len_chars())),
            Query::CharAfter { pos } => {
                let pos = wire_pos(*pos);
                buf.check_pos(pos)?;
                Ok(buf
                    .char_at(pos)
                    .map_or_else(Value::nil, |c| int(c as usize)))
            }
            _ => unreachable!("answered by query_tree"),
        }
    }

    /// Refuse a query that would read the text of a secret being typed (a concealed
    /// prompt's input, SEC-0093): nobody reads it but the prompt, which is answered with
    /// it. On a concealed buffer only the queries listed here are answered (an allow-list,
    /// spec/core/text.md#R89: a query added later is refused until it is listed); a tree
    /// query whose subtree holds the secret is refused wherever it is asked from
    /// (spec/core/tree.md#R64): `(text 0)` would project the prompt's input.
    pub(crate) fn refuse_secret_query(
        &self,
        buffer: BufferId,
        query: &Query,
    ) -> Result<(), WireError> {
        let concealed = |id: BufferId| self.tree.buffer(id).is_some_and(Buffer::is_concealed);
        // The buffer holding a secret: only the minibuffer is ever concealed.
        let secret_buffer = self.minibuffer_buffer().filter(|id| concealed(*id));
        let holds_secret = |node: NodeId| {
            concealed(node)
                || self.buffer_of_node(node).is_some_and(concealed)
                || secret_buffer.is_some_and(|secret| self.tree.is_within(secret, node))
        };
        // Not where point is, how long the input is or how often it changed: a secret's
        // length and the timing of its keys are the owner's (spec/input/minibuffer.md#R90,
        // spec/security/principals.md D20, settled for R90 over R28).
        let allowed_on_secret = matches!(
            query,
            Query::Focus
                | Query::Buffers
                | Query::Packages
                | Query::ApiInfo
                | Query::Setting { .. }
                | Query::SettingType { .. }
                | Query::MajorMode
        );
        let secret = match query {
            Query::Text { node } | Query::Node { node } => holds_secret(*node),
            Query::ElementById { root, .. } => holds_secret(*root) || concealed(buffer),
            Query::Elements { root, .. } => root.is_some_and(holds_secret) || concealed(buffer),
            _ => !allowed_on_secret && concealed(buffer),
        };
        if secret {
            return Err(WireError::new(
                error_kind::EFFECT_DENIED,
                "this buffer holds a secret being typed: its text is the prompt's alone",
            ));
        }
        Ok(())
    }

    /// The transaction log: every content change to any buffer, in order, including the
    /// entries that record undo and redo.
    pub fn log(&self) -> &[Transaction] {
        &self.log
    }

    // ----- change notification -------------------------------------------------------------

    /// Start or stop collecting transaction summaries for [`Editor::drain_changes`]. Off by
    /// default, so a host that never drains does not accumulate them.
    pub fn set_change_tracking(&mut self, on: bool) {
        self.track_changes = on;
        if !on {
            self.summaries.clear();
        }
    }

    /// Take the summaries of the transactions logged since the last call, in order. Each is
    /// the `txn` of a protocol `hook` (docs/reference/protocol.md §6): text edits and tree edits
    /// alike, with their kind. Undo and redo are reported with source `native`. Batches
    /// that only moved point are not reported.
    pub fn drain_changes(&mut self) -> Vec<TxnSummary> {
        std::mem::take(&mut self.summaries)
    }

    /// How many summaries wait for [`Editor::drain_changes`]: a mark for
    /// [`Editor::truncate_change_summaries`].
    pub fn change_summaries_len(&self) -> usize {
        self.summaries.len()
    }

    /// Forget the summaries queued after mark `len`: the host's way of not telling the
    /// functions of `after-change-functions` about their own changes (decision 0121, Emacs's
    /// `inhibit-modification-hooks`).
    pub fn truncate_change_summaries(&mut self, len: usize) {
        self.summaries.truncate(len);
    }

    // ----- undo ----------------------------------------------------------------------------

    /// Whether consecutive `self-insert-command`s share an undo step (up to 20 characters, as
    /// in Emacs). Off by default: every typed character is its own step.
    pub fn amalgamate_inserts(&self) -> bool {
        self.amalgamate
    }

    pub fn set_amalgamate_inserts(&mut self, on: bool) {
        self.amalgamate = on;
        self.amalgam = None;
    }

    /// The undo tree of the current buffer (while a prompt is open, of the prompt). Its
    /// current node is the present state. Each buffer has its own tree over the one log
    /// (UT-0003), so undo in one buffer does not touch another.
    pub fn undo_tree(&self) -> &UndoTree {
        &self.history
    }

    /// Undo the most recent undo step of the current buffer's tree. Returns `false` when
    /// there is nothing to undo. Steps that only changed buffers which have since been
    /// removed are passed over.
    ///
    /// A step whose changes no longer fit the buffer (its text was changed outside the log)
    /// is refused whole, changing nothing: this returns `false`, says
    /// [`crate::undo_fit::UNDO_NOT_IN_BUFFER`] in the echo area, and
    /// [`Editor::undo_refused`] is then true (spec/core/transactions.md#R50).
    pub fn undo(&mut self) -> bool {
        self.undo_refused = false;
        loop {
            match self.undo_step() {
                Some(Some(true)) => return true,
                Some(Some(false)) => {}
                Some(None) | None => return false,
            }
        }
    }

    /// Redo the most recently undone step, or the branch chosen with
    /// [`Editor::select_redo_branch`]. Returns `false` when there is nothing to redo. Steps
    /// that only changed buffers which have since been removed are passed over.
    /// A step that no longer fits is refused as [`Editor::undo`] refuses one.
    pub fn redo(&mut self) -> bool {
        self.undo_refused = false;
        loop {
            match self.redo_step() {
                Some(Some(true)) => return true,
                Some(Some(false)) => {}
                Some(None) | None => return false,
            }
        }
    }

    /// Move one step back in the undo tree. `None` at the root; `Some(None)` when the step
    /// does not fit its buffer, refused and nothing changed; otherwise whether the step
    /// changed a buffer that still exists.
    fn undo_step(&mut self) -> Option<Option<bool>> {
        let at = self.history.current();
        self.history.parent(at)?;
        if !self.steps_fit(&[(at, true)]) {
            self.refuse_unfit_step();
            return Some(None);
        }
        if !self.replay_allowed(&[at]) {
            return Some(None);
        }
        let step = self.history.step_back()?;
        let mut changed = false;
        for i in (0..self.history.transactions(step).len()).rev() {
            let of = self.history.transactions(step)[i];
            changed |= self.replay(of, TxnKind::Undo { of });
        }
        self.amalgam = None;
        Some(Some(changed))
    }

    /// Move one step forward in the undo tree. `None` when there is no step to redo;
    /// `Some(None)` when it does not fit, as for [`Editor::undo_step`].
    fn redo_step(&mut self) -> Option<Option<bool>> {
        let next = self.history.redo_target(self.history.current())?;
        if !self.steps_fit(&[(next, false)]) {
            self.refuse_unfit_step();
            return Some(None);
        }
        if !self.replay_allowed(&[next]) {
            return Some(None);
        }
        let step = self.history.step_forward()?;
        let mut changed = false;
        for i in 0..self.history.transactions(step).len() {
            let of = self.history.transactions(step)[i];
            changed |= self.replay(of, TxnKind::Redo { of });
        }
        self.amalgam = None;
        Some(Some(changed))
    }

    /// The steps redo can go to from here: one per branch of history, oldest first.
    pub fn redo_branches(&self) -> &[UndoNodeId] {
        self.history.children(self.history.current())
    }

    /// Choose which branch the next [`Editor::redo`] follows. `step` must be one of
    /// [`Editor::redo_branches`].
    pub fn select_redo_branch(&mut self, step: UndoNodeId) -> bool {
        self.redo_branches().contains(&step) && self.history.prefer(step)
    }

    /// Travel through the undo tree to any step, undoing and redoing as needed. Returns
    /// `false` if there is no such step, or if a step on the way no longer fits its buffer:
    /// the whole way is checked first and nothing is changed then, as [`Editor::undo`]
    /// refuses a step.
    pub fn undo_goto(&mut self, step: UndoNodeId) -> bool {
        self.undo_refused = false;
        let path = self.history.path_from_root(step);
        if path.is_empty() {
            return false;
        }
        let index: HashMap<UndoNodeId, usize> =
            path.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        let mut way = Vec::new();
        let mut at = self.history.current();
        let shared = loop {
            match index.get(&at).copied() {
                Some(i) => break i,
                None => {
                    way.push((at, true));
                    match self.history.parent(at) {
                        Some(parent) => at = parent,
                        None => return false,
                    }
                }
            }
        };
        way.extend(path[shared + 1..].iter().map(|n| (*n, false)));
        if !self.steps_fit(&way) {
            self.refuse_unfit_step();
            return false;
        }
        let steps: Vec<UndoNodeId> = way.iter().map(|(step, _)| *step).collect();
        if !self.replay_allowed(&steps) {
            return false;
        }
        for _ in way.iter().filter(|(_, undo)| *undo) {
            self.undo_step();
        }
        for next in &path[shared + 1..] {
            self.history.prefer(*next);
            self.redo_step();
        }
        true
    }

    /// Whether the principal running now may replay `steps`: none of their transactions
    /// changes a buffer that takes only the owner's edits, unless the owner runs it
    /// (spec/input/commands.md#R97, spec/security/principals.md#R51). A refusal changes
    /// nothing, is said, and is kept for the command to return ([`Editor::undo_denial`]).
    fn replay_allowed(&mut self, steps: &[UndoNodeId]) -> bool {
        self.undo_denied = None;
        let buffers: Vec<BufferId> = steps
            .iter()
            .flat_map(|step| self.history.transactions(*step))
            .filter_map(|of| self.log.get(*of).map(|txn| txn.buffer))
            .collect();
        for buffer in buffers {
            if let Err(error) = self.refuse_others_edit(buffer) {
                self.undo_refused = true;
                self.set_message(error.message.clone());
                self.undo_denied = Some(error);
                return false;
            }
        }
        true
    }

    /// The refusal of the last undo, redo or undo-goto to a principal other than the
    /// owner, as the error its command returns.
    pub(crate) fn undo_denial(&mut self) -> Result<(), WireError> {
        match self.undo_denied.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Invert or re-apply the logged edit `of`, and log that as an undo or redo entry.
    /// Returns `false`, doing nothing, if the edit's buffer has been removed.
    fn replay(&mut self, of: TxnId, kind: TxnKind) -> bool {
        let txn = &self.log[of];
        if txn.changes.iter().any(Change::is_tree_change) {
            if txn.changes.iter().all(Change::is_tree_change) {
                return self.replay_tree(of, kind);
            }
            return self.replay_mixed(of, kind);
        }
        if self.tree.buffer(txn.buffer).is_none() {
            return false;
        }
        self.tree.note_text(txn.buffer);
        let Some(buf) = self.tree.buffer_mut(txn.buffer) else {
            return false;
        };
        let point_before = buf.point();
        if matches!(kind, TxnKind::Undo { .. }) {
            for change in txn.changes.iter().rev() {
                buf.revert(change);
            }
            buf.set_point(txn.point_before);
            buf.content_state = self.state_before[of];
        } else {
            for change in &txn.changes {
                buf.apply(change);
            }
            buf.set_point(txn.point_after);
            buf.content_state = Some(of);
        }
        let entry = Transaction {
            id: self.log.len(),
            buffer: txn.buffer,
            rev: buf.bump_rev(),
            source: TxnSource::Native,
            invoke: None,
            kind,
            changes: Vec::new(),
            point_before,
            point_after: buf.point(),
        };
        let changes = txn.changes.len();
        let buffer = entry.buffer;
        self.log.push(entry);
        self.state_before.push(None);
        if !self.tree.is_buffer(buffer) {
            self.sync_rendered_around(buffer);
        }
        let kind = match kind {
            TxnKind::Undo { .. } => ChangeKind::Undo,
            _ => ChangeKind::Redo,
        };
        self.note_summary(buffer, TxnSource::Native, kind, changes, Vec::new());
        true
    }

    // ----- tree edits ----------------------------------------------------------------------

    /// Insert an element with local name `name` and `attrs` under `parent` at `index`
    /// (clamped to the number of children). One transaction in the log: undo takes the
    /// element out again and redo puts the same node, with the same id, back.
    pub fn insert_element(
        &mut self,
        parent: NodeId,
        index: usize,
        name: &str,
        attrs: &[(&str, &str)],
    ) -> Result<NodeId, WireError> {
        let node = self.tree.insert_element(parent, index, name, attrs)?;
        self.commit_inserted(node, parent);
        Ok(node)
    }

    /// Insert a text leaf holding `text` under element `parent` at `index` (clamped): inline
    /// text of a document. One transaction, undone and redone like
    /// [`Editor::insert_element`]. A buffer is not made this way: `parent` may not be the
    /// root or a `document` element ([`Editor::create_buffer`] makes buffers).
    pub fn insert_text_node(
        &mut self,
        parent: NodeId,
        index: usize,
        text: &str,
    ) -> Result<NodeId, WireError> {
        let inline = self
            .tree
            .element(parent)
            .is_some_and(|element| element.local_name() != crate::tree::DOCUMENT);
        if self.tree.node(parent).is_some() && !inline {
            return Err(WireError::new(
                NOT_A_CONTAINER,
                format!("node {parent} cannot hold inline text"),
            ));
        }
        let node = self.tree.insert_text(parent, index, text)?;
        self.commit_inserted(node, parent);
        Ok(node)
    }

    fn commit_inserted(&mut self, node: NodeId, parent: NodeId) {
        let index = self.tree.index_in_parent(node).expect("just inserted");
        self.commit_tree(
            parent,
            Change::InsertNode {
                node,
                parent,
                index,
            },
        );
    }

    /// Whether `node` may be moved or removed by a tree transaction: it exists, is not the
    /// root, and neither it nor anything below it is a buffer or a workspace. Those carry
    /// state outside the tree (keymap layers, visited files, undo histories) and are removed
    /// with [`Editor::remove_node`], which is not undoable.
    pub(crate) fn check_free_subtree(&self, node: NodeId) -> Result<(), WireError> {
        if self.tree.node(node).is_none() {
            return Err(WireError::new(UNKNOWN_NODE, format!("no node {node}")));
        }
        let fixed =
            node == Tree::ROOT
                || self.tree.descendants(node).into_iter().any(|id| {
                    self.tree.is_buffer(id) || self.workspaces.iter().any(|w| w.id == id)
                });
        if fixed {
            return Err(WireError::new(
                CANNOT_REMOVE,
                format!("node {node} holds a buffer or a workspace, or is the root"),
            ));
        }
        Ok(())
    }

    /// Remove `node` and everything below it as one transaction. Undo puts the same nodes
    /// back in the same place. Buffers and workspaces are not removed this way (see
    /// [`Editor::remove_node`]).
    pub fn remove_subtree(&mut self, node: NodeId) -> Result<(), WireError> {
        self.check_free_subtree(node)?;
        let (parent, index) = self.tree.detach(node)?;
        self.commit_tree(
            parent,
            Change::RemoveNode {
                node,
                parent,
                index,
            },
        );
        Ok(())
    }

    /// Move `node`, with everything below it, to position `index` among the children of
    /// `parent` as one transaction. Buffers and workspaces are not moved this way.
    pub fn move_node(
        &mut self,
        node: NodeId,
        parent: NodeId,
        index: usize,
    ) -> Result<(), WireError> {
        self.check_free_subtree(node)?;
        let from = self.tree.move_node(node, parent, index)?;
        let to = (parent, self.tree.index_in_parent(node).expect("just moved"));
        if from != to {
            self.commit_tree(parent, Change::MoveNode { node, from, to });
        }
        Ok(())
    }

    /// Set attribute `name` of element `node`, or remove it with `None`, as one transaction.
    /// Setting an attribute to the value it has logs nothing.
    pub fn set_attribute(
        &mut self,
        node: NodeId,
        name: &str,
        value: Option<&str>,
    ) -> Result<(), WireError> {
        let old = self.tree.set_attr(node, name, value)?;
        if old.as_deref() != value {
            self.commit_tree(
                node,
                Change::SetAttr {
                    node,
                    name: name.to_owned(),
                    old,
                    value: value.map(str::to_owned),
                },
            );
        }
        Ok(())
    }

    /// Log an applied tree change. `anchor` is a node that is in the tree afterwards and
    /// tells which workspace's undo history the step belongs to.
    fn commit_tree(&mut self, anchor: NodeId, change: Change) {
        let group = match self.active_group {
            Some(group) => group,
            None => self.fresh_group(),
        };
        let id = self.log.len();
        self.state_before.push(None);
        let tree = crate::batch::tree_edits(std::slice::from_ref(&change), false);
        let mut around = Vec::new();
        crate::batch::touched(&change, &mut around);
        around.dedup();
        self.log.push(Transaction {
            id,
            buffer: anchor,
            rev: 0,
            source: TxnSource::Native,
            invoke: None,
            kind: TxnKind::Edit,
            changes: vec![change],
            point_before: 0,
            point_after: 0,
        });
        self.record_step(anchor, group, id);
        self.amalgam = None;
        // A rendered document the change is in is projected again, if the change is one
        // that a projection can see.
        for node in around {
            self.sync_rendered_around(node);
        }
        self.note_summary(anchor, TxnSource::Native, ChangeKind::Edit, 0, tree);
    }

    /// Invert or re-apply the logged tree edit `of`, and log that. Returns `false` if nothing
    /// could be done because the nodes involved have since been removed for good.
    fn replay_tree(&mut self, of: TxnId, kind: TxnKind) -> bool {
        let txn = &self.log[of];
        let anchor = txn.buffer;
        let undo = matches!(kind, TxnKind::Undo { .. });
        let mut done = false;
        let apply = |tree: &mut Tree, change: &Change| -> bool {
            crate::batch::replay_tree_change(tree, change, undo)
        };
        if undo {
            for change in txn.changes.iter().rev() {
                done |= apply(&mut self.tree, change);
            }
        } else {
            for change in &txn.changes {
                done |= apply(&mut self.tree, change);
            }
        }
        if !done {
            return false;
        }
        let mut touched = Vec::new();
        for change in &self.log[of].changes {
            crate::batch::touched(change, &mut touched);
        }
        touched.dedup();
        for node in touched {
            self.sync_rendered_around(node);
        }
        let tree = crate::batch::tree_edits(&self.log[of].changes, undo);
        let change_kind = if undo {
            ChangeKind::Undo
        } else {
            ChangeKind::Redo
        };
        self.note_summary(anchor, TxnSource::Native, change_kind, 0, tree);
        self.log.push(Transaction {
            id: self.log.len(),
            buffer: anchor,
            rev: 0,
            source: TxnSource::Native,
            invoke: None,
            kind,
            changes: Vec::new(),
            point_before: 0,
            point_after: 0,
        });
        self.state_before.push(None);
        true
    }

    // ----- kill ring -----------------------------------------------------------------------

    /// Killed text, oldest first.
    pub fn kill_ring(&self) -> &[String] {
        &self.kill_ring
    }

    /// Put `text` on the kill ring, newest, as a command that copies something does
    /// (`kill-new`).
    pub fn kill_new(&mut self, text: String) {
        self.push_copied(text);
    }

    // ----- default commands ----------------------------------------------------------------

    /// Insert `count` copies of `c` at point as one user transaction.
    fn insert_chars(&mut self, buffer: BufferId, c: char, count: usize) -> Result<(), WireError> {
        if count == 0 {
            return Ok(());
        }
        let many = if count == 1 {
            None
        } else {
            Some(crate::unicode::repeated(c, count)?)
        };
        self.edit(buffer, TxnSource::User, None, |rec| {
            let point = rec.buffer().point();
            match &many {
                None => rec.insert(point, c.encode_utf8(&mut [0; 4])),
                Some(text) => rec.insert(point, text),
            }
        })?;
        Ok(())
    }

    /// Delete `count` characters before point (`forward` false) or after it.
    fn delete_chars(
        &mut self,
        buffer: BufferId,
        count: usize,
        forward: bool,
    ) -> Result<(), WireError> {
        self.edit(buffer, TxnSource::User, None, |rec| {
            let (point, max) = (rec.buffer().point(), rec.buffer().len_chars());
            if forward {
                rec.delete(point, point.saturating_add(count).min(max))
            } else {
                rec.delete(point.saturating_sub(count), point)
            }
        })?;
        Ok(())
    }

    fn move_chars(&mut self, buffer: BufferId, by: i64) -> Result<(), WireError> {
        let buf = self.buf(buffer)?;
        let target = (buf.point() as i64)
            .saturating_add(by)
            .clamp(0, buf.len_chars() as i64);
        // At an end of the buffer Emacs signals, which stops a keyboard macro
        // (spec/input/kmacro.md#R26).
        if by != 0 && target as usize == buf.point() {
            self.kmacro_bell(if by > 0 {
                "End of buffer"
            } else {
                "Beginning of buffer"
            });
        }
        self.set_point(buffer, target as usize)
    }

    /// Move point by whole lines, keeping the column where the lines are long enough. In
    /// `visual-line-mode` by screen rows, keeping the screen column, as Emacs's
    /// `line-move-visual` does.
    fn move_lines(&mut self, buffer: BufferId, by: i64) -> Result<(), WireError> {
        if let Some(width) = self.wrap_width(buffer) {
            let buf = self.buf(buffer)?;
            let moved = crate::wrap::screen_vertical(buf, width, buf.point(), by, self.goal_column);
            let Some((pos, goal)) = moved else {
                self.kmacro_bell(if by > 0 {
                    "End of buffer"
                } else {
                    "Beginning of buffer"
                });
                return Ok(());
            };
            self.goal_column = Some(goal);
            self.keep.goal_column = true;
            return self.set_point(buffer, pos);
        }
        let buf = self.buf(buffer)?;
        let line = buf.line_of(buf.point());
        let column = self
            .goal_column
            .unwrap_or(buf.point() - buf.line_start(line));
        let target = (line as i64)
            .saturating_add(by)
            .clamp(0, buf.len_lines() as i64 - 1) as usize;
        let pos = (buf.line_start(target) + column).min(buf.line_end(target));
        if by != 0 && target == line {
            self.kmacro_bell(if by > 0 {
                "End of buffer"
            } else {
                "Beginning of buffer"
            });
        }
        self.goal_column = Some(column);
        self.keep.goal_column = true;
        self.set_point(buffer, pos)
    }

    fn install_defaults(&mut self) {
        use Effect::{Local, Pure, Reversible};

        /// The repeat count of a command: the prefix argument, or 1.
        fn count(inv: &Invocation) -> i64 {
            inv.prefix_arg.unwrap_or(1)
        }
        /// The repeat count for commands that do nothing with a negative argument.
        fn times(inv: &Invocation) -> usize {
            usize::try_from(count(inv)).unwrap_or(0)
        }

        self.define_command(
            Command::new(
                SELF_INSERT,
                Reversible,
                "Insert the character you type.",
                here!(),
            )
            .run(|ed, inv| {
                let c = inv.last_key.and_then(|k| k.text()).ok_or_else(|| {
                    WireError::new(
                        error_kind::BAD_KEY,
                        "self-insert-command needs a printable key",
                    )
                })?;
                match ed.input_method_insert(inv.buffer, c, times(inv)) {
                    Some(typed) => typed?,
                    // Evil's replace state (`R`) types over the characters at point.
                    None => match ed.evil_overwrite(inv.buffer, c, times(inv)) {
                        Some(typed) => typed?,
                        None => ed.insert_chars(inv.buffer, c, times(inv))?,
                    },
                }
                if c == ' ' {
                    ed.auto_fill_after(inv.buffer, false);
                }
                Ok(())
            }),
        );
        self.define_command(Command::new("newline", Reversible, "Insert a newline. In auto-fill-mode the line it ends is filled; in a mode with an \
             indent function (Typst, helia) the new line is indented.", here!()).keys(&[(GLOBAL_LAYER, "RET")]).run(|ed, inv| {
                ed.insert_chars(inv.buffer, '\n', times(inv))?;
                ed.auto_fill_after(inv.buffer, true);
                ed.indent_new_line(inv.buffer);
                Ok(())
            }));
        self.define_command(
            Command::new(
                "delete-backward-char",
                Reversible,
                "Delete the character before point.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "DEL")])
            .run(
                |ed, inv| match ed.evil_replace_backspace(inv.buffer, times(inv)) {
                    // Evil's replace state puts back what was typed over.
                    Some(done) => done,
                    None => ed.delete_chars(inv.buffer, times(inv), false),
                },
            ),
        );
        self.define_command(
            Command::new(
                "delete-char",
                Reversible,
                "Delete the character after point.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-d"), (GLOBAL_LAYER, "<delete>")])
            .run(|ed, inv| ed.delete_chars(inv.buffer, times(inv), true)),
        );
        self.define_command(
            Command::new(
                "kill-line",
                Reversible,
                "Kill the rest of the line, or the line break when point is at the end of a line. \
                 With a prefix argument N, kill N lines on from point, line breaks and all; with \
                 0, back to the line's start; with a negative N, back to the start of the line N \
                 lines up. The text goes to the kill ring.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-k")])
            .run(|ed, inv| {
                let buf = ed.buf(inv.buffer)?;
                let point = buf.point();
                let line = buf.line_of(point);
                let Some(n) = inv.prefix_arg else {
                    let eol = buf.line_end(line);
                    let end = if eol == point {
                        (point + 1).min(buf.len_chars())
                    } else {
                        eol
                    };
                    if end == point {
                        ed.set_message("End of buffer");
                        ed.kmacro_bell("End of buffer");
                        return Ok(());
                    }
                    return crate::simple::kill_text(ed, inv.buffer, point, end, false);
                };
                if n > 0 {
                    // N lines on: to the start of the line N below, or the buffer's end.
                    let below = line.saturating_add(n as usize);
                    let end = if below >= buf.len_lines() {
                        buf.len_chars()
                    } else {
                        buf.line_start(below)
                    };
                    return crate::simple::kill_text(ed, inv.buffer, point, end, false);
                }
                // 0: back to this line's start; -N: to the start of the line N up. A kill
                // before point, as Emacs's joins it.
                let start = buf.line_start(line.saturating_sub(n.unsigned_abs() as usize));
                crate::simple::kill_text(ed, inv.buffer, start, point, true)
            }),
        );
        self.define_command(
            Command::new(
                "yank",
                Reversible,
                "Insert the most recently killed text at point, leaving the mark at its start and \
                 point at its end.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-y")])
            .run(|ed, inv| {
                let Some(text) = ed.take_yank() else {
                    ed.set_message("Kill ring is empty");
                    return Ok(());
                };
                let start = ed.buf(inv.buffer)?.point();
                ed.push_mark(inv.buffer, start, false);
                ed.edit(inv.buffer, TxnSource::User, None, |rec| {
                    rec.insert(rec.buffer().point(), &text)
                })?;
                ed.note_yank(inv.buffer, start, &text);
                Ok(())
            }),
        );
        self.define_command(
            Command::new(
                "forward-char",
                Local,
                "Move point right one character.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-f"), (GLOBAL_LAYER, "<right>")])
            .run(|ed, inv| ed.move_chars(inv.buffer, count(inv))),
        );
        self.define_command(
            Command::new(
                "backward-char",
                Local,
                "Move point left one character.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-b"), (GLOBAL_LAYER, "<left>")])
            .run(|ed, inv| ed.move_chars(inv.buffer, count(inv).saturating_neg())),
        );
        self.define_command(
            Command::new(
                "next-line",
                Local,
                "Move point down one line, keeping its column.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-n"), (GLOBAL_LAYER, "<down>")])
            .run(|ed, inv| ed.move_lines(inv.buffer, count(inv))),
        );
        self.define_command(
            Command::new(
                "previous-line",
                Local,
                "Move point up one line, keeping its column.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-p"), (GLOBAL_LAYER, "<up>")])
            .run(|ed, inv| ed.move_lines(inv.buffer, count(inv).saturating_neg())),
        );
        self.define_command(
            Command::new(
                "move-beginning-of-line",
                Local,
                "Move point to the beginning of the line.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-a"), (GLOBAL_LAYER, "<home>")])
            .run(|ed, inv| {
                let buf = ed.buf(inv.buffer)?;
                let pos = buf.line_start(buf.line_of(buf.point()));
                ed.set_point(inv.buffer, pos)
            }),
        );
        self.define_command(
            Command::new(
                "move-end-of-line",
                Local,
                "Move point to the end of the line.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-e"), (GLOBAL_LAYER, "<end>")])
            .run(|ed, inv| {
                let buf = ed.buf(inv.buffer)?;
                let pos = buf.line_end(buf.line_of(buf.point()));
                ed.set_point(inv.buffer, pos)
            }),
        );
        self.define_command(
            Command::new(
                "beginning-of-buffer",
                Local,
                "Move point to the beginning of the buffer, leaving the mark where it was \
                 unless the region is active.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "M-<")])
            .run(|ed, inv| {
                ed.push_mark_unless_active(inv.buffer);
                ed.set_point(inv.buffer, 0)
            }),
        );
        self.define_command(
            Command::new(
                "end-of-buffer",
                Local,
                "Move point to the end of the buffer, leaving the mark where it was unless the \
                 region is active.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "M->")])
            .run(|ed, inv| {
                ed.push_mark_unless_active(inv.buffer);
                let max = ed.buf(inv.buffer)?.len_chars();
                ed.set_point(inv.buffer, max)
            }),
        );
        self.define_command(
            Command::new("undo", Reversible, "Undo the last change.", here!())
                .keys(&[(GLOBAL_LAYER, "C-/"), (GLOBAL_LAYER, "s-z")])
                .run(|ed, _| {
                    if !ed.undo() && !ed.undo_refused() {
                        ed.set_message("No further undo information");
                    }
                    ed.undo_denial()
                }),
        );
        self.define_command(
            Command::new("redo", Reversible, "Redo the last undone change.", here!())
                .keys(&[(GLOBAL_LAYER, "C-?"), (GLOBAL_LAYER, "s-Z")])
                .run(|ed, _| {
                    if !ed.redo() && !ed.undo_refused() {
                        ed.set_message("No further redo information");
                    }
                    ed.undo_denial()
                }),
        );
        self.define_command(
            Command::new(
                "undo-switch-branch",
                Local,
                "Choose the next branch of the undo tree as the one redo follows.",
                here!(),
            )
            .run(|ed, _| {
                let branches = ed.redo_branches();
                let current = ed.history.redo_target(ed.history.current());
                let Some(at) = branches.iter().position(|b| Some(*b) == current) else {
                    ed.set_message("No further redo information");
                    return Ok(());
                };
                let (next, total) = ((at + 1) % branches.len(), branches.len());
                let step = branches[next];
                ed.history.prefer(step);
                ed.set_message(format!("Redo branch {} of {total}", next + 1));
                Ok(())
            }),
        );
        self.define_command(
            Command::new(
                "describe-key",
                Pure,
                "Read a key sequence and show in *Help* what it runs: the command, its effect \
                 class, where it is defined and its documentation.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-h k")])
            .run(|ed, _| {
                ed.describing = true;
                ed.set_message("Describe key:");
                Ok(())
            }),
        );
        self.define_command(
            Command::new(
                "keyboard-quit",
                Local,
                "Cancel the current key sequence and prefix argument, deactivate the mark, ask \
                 Lisp commands still running in the background and the last command's jobs to \
                 stop, and stop waiting for a page that is loading.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "C-g")])
            .run(|ed, _| {
                // An expression waiting for its value is forgotten (spec/input/evil.md#R147).
                ed.expression_forget(None);
                // A keyboard macro being defined is dropped, as Emacs's
                // `kmacro-keyboard-quit` does (spec/input/kmacro.md#R4).
                let dropped = ed.kmacro_keyboard_quit();
                ed.deactivate_mark(ed.current_buffer());
                ed.readers.char_wait = None;
                ed.query_replace_finish();
                ed.describing = false;
                ed.describing_briefly = false;
                ed.request_cancel();
                // The jobs of the command the user waits for (decision 0102).
                if ed.cancel_waited_progress() > 0 {
                    ed.set_message("Quit: the job was cancelled");
                    return Ok(());
                }
                if ed.cancel_loads(ed.main_buffer()) {
                    ed.set_message("Stopped loading");
                    return Ok(());
                }
                ed.set_message(if dropped {
                    "Quit: the keyboard macro being defined was dropped"
                } else {
                    "Quit"
                });
                Ok(())
            }),
        );
        self.define_command(Command::new("universal-argument", Local, "Begin a prefix argument for the next command: C-u alone means 4, each further C-u \
             multiplies by 4, and digits or - typed after it give the number.", here!()).keys(&[(GLOBAL_LAYER, "C-u")]).run(|ed, _| {
                match &mut ed.prefix {
                    None => {
                        ed.prefix = Some(PrefixArg {
                            universal: 1,
                            ..PrefixArg::default()
                        });
                        ed.set_prefix_layer(true);
                    }
                    Some(arg) if arg.digits.is_none() && !arg.negative => arg.universal += 1,
                    // After digits, C-u ends the argument so the next digit is typed, not read.
                    Some(_) => ed.set_prefix_layer(false),
                }
                ed.keep_prefix();
                Ok(())
            }));
        self.define_command(
            Command::new(
                "digit-argument",
                Local,
                "Add the typed digit to the prefix argument for the next command.",
                here!(),
            )
            .keys(&[
                (GLOBAL_LAYER, "M-0"),
                (GLOBAL_LAYER, "M-1"),
                (GLOBAL_LAYER, "M-2"),
                (GLOBAL_LAYER, "M-3"),
                (GLOBAL_LAYER, "M-4"),
                (GLOBAL_LAYER, "M-5"),
                (GLOBAL_LAYER, "M-6"),
                (GLOBAL_LAYER, "M-7"),
                (GLOBAL_LAYER, "M-8"),
                (GLOBAL_LAYER, "M-9"),
            ])
            .run(|ed, inv| {
                let digit = match inv.last_key.map(|k| k.key) {
                    Some(Key::Char(c)) => c.to_digit(10),
                    _ => None,
                }
                .ok_or_else(|| {
                    WireError::new(error_kind::BAD_KEY, "digit-argument needs a digit key")
                })?;
                let arg = ed.prefix.get_or_insert_with(PrefixArg::default);
                arg.digits = Some(
                    arg.digits
                        .unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(i64::from(digit)),
                );
                ed.set_prefix_layer(true);
                ed.keep_prefix();
                Ok(())
            }),
        );
        self.define_command(
            Command::new(
                "negative-argument",
                Local,
                "Negate the prefix argument for the next command.",
                here!(),
            )
            .keys(&[(GLOBAL_LAYER, "M--")])
            .run(|ed, _| {
                let arg = ed.prefix.get_or_insert_with(PrefixArg::default);
                arg.negative = !arg.negative;
                ed.set_prefix_layer(true);
                ed.keep_prefix();
                Ok(())
            }),
        );
        for digit in '0'..='9' {
            self.keymaps
                .bind(
                    UNIVERSAL_ARGUMENT_LAYER,
                    &[KeyChord::char(digit)],
                    "digit-argument",
                )
                .expect("predefined layer");
        }
        self.keymaps
            .bind(
                UNIVERSAL_ARGUMENT_LAYER,
                &[KeyChord::char('-')],
                "negative-argument",
            )
            .expect("predefined layer");
    }

    /// Called by the prefix-argument commands: the argument survives this command.
    fn keep_prefix(&mut self) {
        self.keep.prefix = true;
        if let Some(value) = self.prefix_arg() {
            self.set_message(format!("Prefix argument: {value}"));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn type_str(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            editor.handle_key(KeyChord::char(c));
        }
    }

    fn keys(editor: &mut Editor, seq: &str) -> KeyOutcome {
        let seq: KeySeq = seq.parse().unwrap();
        let mut last = KeyOutcome::Pending;
        for chord in seq.chords() {
            last = editor.handle_key(*chord);
        }
        last
    }

    // spec: input/commands#R35
    #[test]
    fn typing_inserts_and_undo_reverts_in_order() {
        let mut ed = Editor::new();
        type_str(&mut ed, "hi there");
        assert_eq!(ed.text(), "hi there");
        assert_eq!(ed.point(), 8);
        keys(&mut ed, "C-/");
        assert_eq!(ed.text(), "hi ther");
        keys(&mut ed, "C-?");
        assert_eq!(ed.text(), "hi there");
    }

    #[test]
    fn ops_are_atomic() {
        let mut ed = Editor::new();
        type_str(&mut ed, "abc");
        let err = ed
            .apply_ops(
                1,
                &[
                    Op::Insert {
                        pos: 0,
                        text: "x".into(),
                    },
                    Op::Delete { start: 2, end: 99 },
                ],
                TxnSource::Lisp,
                None,
            )
            .unwrap_err();
        assert_eq!(err.kind, error_kind::OUT_OF_RANGE);
        assert_eq!(ed.text(), "abc");
    }

    // spec: input/commands#R35
    #[test]
    fn batches_with_one_invoke_id_undo_together() {
        let mut ed = Editor::new();
        type_str(&mut ed, "word");
        ed.apply_ops(
            1,
            &[Op::Delete { start: 0, end: 4 }],
            TxnSource::Lisp,
            Some(7),
        )
        .unwrap();
        ed.apply_ops(
            1,
            &[Op::Insert {
                pos: 0,
                text: "WORD".into(),
            }],
            TxnSource::Lisp,
            Some(7),
        )
        .unwrap();
        assert_eq!(ed.text(), "WORD");
        assert!(ed.undo());
        assert_eq!(ed.text(), "word");
        assert_eq!(ed.point(), 4);
    }

    #[test]
    fn point_follows_edits_like_an_advancing_marker() {
        let mut ed = Editor::new();
        type_str(&mut ed, "hello");
        ed.apply_ops(
            1,
            &[Op::Insert {
                pos: 0,
                text: "ab".into(),
            }],
            TxnSource::Lisp,
            None,
        )
        .unwrap();
        assert_eq!(ed.point(), 7);
        ed.apply_ops(1, &[Op::Delete { start: 5, end: 7 }], TxnSource::Lisp, None)
            .unwrap();
        assert_eq!(ed.point(), 5);
        ed.apply_ops(1, &[Op::Delete { start: 0, end: 1 }], TxnSource::Lisp, None)
            .unwrap();
        assert_eq!(ed.point(), 4);
    }

    #[test]
    fn queries_answer_in_character_offsets() {
        let mut ed = Editor::new();
        type_str(&mut ed, "aλb");
        assert_eq!(ed.query(1, &Query::PointMax), Ok(Value::Int(3)));
        assert_eq!(ed.query(1, &Query::Point), Ok(Value::Int(3)));
        assert_eq!(
            ed.query(1, &Query::CharAfter { pos: 1 }),
            Ok(Value::Int(0x3bb))
        );
        assert_eq!(ed.query(1, &Query::CharAfter { pos: 3 }), Ok(Value::nil()));
        assert_eq!(
            ed.query(1, &Query::BufferSubstring { start: 1, end: 3 }),
            Ok(Value::Str("λb".into()))
        );
        assert_eq!(
            ed.query(2, &Query::Point).unwrap_err().kind,
            error_kind::UNKNOWN_BUFFER
        );
    }

    // spec: input/commands#R25, input/keymaps#R32, input/keymaps#R34
    #[test]
    fn prefix_keys_wait_and_remote_commands_are_handed_back() {
        let mut ed = Editor::new();
        ed.define_command_with(
            CommandSpec {
                name: "upcase-word".into(),
                effect: Effect::Reversible,
                doc: String::new(),
                source: edom_protocol::SourceLoc {
                    file: "lisp/examples/commands.rkt".into(),
                    line: 12,
                },
            },
            Handler::Remote,
        );
        ed.bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word")
            .unwrap();
        assert_eq!(ed.handle_key(KeyChord::ctrl('c')), KeyOutcome::Pending);
        match ed.handle_key(KeyChord::char('u')) {
            KeyOutcome::Remote(inv) => assert_eq!(inv.command, "upcase-word"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(ed.text(), "", "the prefix must not self-insert");
    }

    // spec: input/keymaps#R50, input/keymaps#R51
    #[test]
    fn describe_key_reports_binding_command_effect_and_source() {
        let mut ed = Editor::new();
        let d = ed.describe_key(&"C-/".parse().unwrap()).unwrap();
        assert_eq!(
            (d.command.as_str(), d.layer.as_str()),
            ("undo", GLOBAL_LAYER)
        );
        let spec = d.spec.unwrap();
        assert_eq!(spec.effect, Effect::Reversible);
        assert!(spec.source.file.ends_with("editor.rs"));

        keys(&mut ed, "C-h k");
        keys(&mut ed, "a");
        assert_eq!(ed.text(), "", "the described key must not run");
        let message = ed.help_text().unwrap();
        assert!(
            message.contains("self-insert-command") && message.contains("reversible"),
            "{message}"
        );
    }

    // spec: input/keymaps#R32, input/keymaps#R34
    #[test]
    fn unbound_sequences_are_reported() {
        let mut ed = Editor::new();
        assert!(matches!(keys(&mut ed, "C-c C-z"), KeyOutcome::Unbound(_)));
        assert!(
            matches!(ed.bind_key_str("nope", "a", "x"), Err(e) if e.kind == error_kind::UNKNOWN_LAYER)
        );
        assert!(
            matches!(ed.bind_key_str(GLOBAL_LAYER, "C-", "x"), Err(e) if e.kind == error_kind::BAD_KEY)
        );
    }
}
