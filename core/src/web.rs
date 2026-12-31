//! Web pages shown by the host's web view (decision 0013, `docs/design/decisions/webview.md`).
//!
//! A front end that can show real web pages (the macOS shell, with WKWebView) says so with
//! [`Editor::set_web_host`]. From then on `browse-url` for an `http:` or `https:` URL makes
//! a page buffer that the host shows in a web view instead of fetching and rendering it
//! here. The core does not know what a web view is. It talks to the host in two queues:
//!
//! - [`WebCommand`]s the host takes with [`Editor::take_web_commands`] and obeys: open a
//!   URL for a buffer, go back, reload, close, evaluate a script, find a string.
//! - [`WebEvent`]s the host reports with [`Editor::web_event`]: where the view is in its
//!   loading and its history, and the strings the injected script ([`USER_SCRIPT`]) posts.
//!
//! **The mirror.** The script reports the page as a filtered tree (links, buttons, form
//! fields, headings, landmarks, text) and keeps it current. A thread of its own
//! (`edom-mirror`) parses each report and builds the nodes with their final ids; the
//! editor's thread grafts them under the buffer's `document` element with authority
//! [`Authority::Mirrored`], the way a fetched page is attached. The buffer's text is the
//! mirror's projection, so the link list, search over the protocol, yanking and the node
//! queries of protocol version 2 work on a live page. Nothing of this is in the undo log.
//!
//! **Keys.** edom's keymap sees every key first. While the page has the keyboard
//! ([`Editor::web_keys_owner`]: evil's insert state on a web page, or a focused text field
//! with evil off) only the layer [`WEB_INSERT_LAYER`] is consulted, and every key it does
//! not bind resolves to the command [`WEB_PASS_KEY`], which is what `describe-key` reports.
//! A host with a real keyboard never sends such a key here: it asks
//! [`Editor::web_key_goes_to_page`] and lets the web view have it.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, KeyChord, Sexp, Value, WireError};
use url::Url;

use crate::browse::{BackgroundWaker, Page, PAGE_ERROR};
use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, RenderedForm};
use crate::evil::EvilState;
use crate::focus::NODE_PRECEDENCE;
use crate::here;
use crate::keymap::{BindingTarget, KeyBinding, Lookup};
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};
use crate::project::{Nodes, Projection, Seen, TextOf};
use crate::tree::{Authority, Fragment, NodeId, NodeIds, NodeSpec, Role};

mod ask;
mod bar;
mod certs;
mod download;
mod extensions;
mod field_edit;
mod nav;
pub(crate) mod reading;
pub(crate) mod seal;
pub use ask::{WebAnswer, WebQuestion};
pub use bar::PageSecurity;
pub(crate) use download::clean_name as clean_download_name;
pub use download::remove_temp_dir as remove_download_dir;
pub use download::{PdfArrived, WebDownload};
pub use extensions::{
    WebExtensionCommand, WebExtensionEvent, WebExtensionFound, WebExtensionGrants,
    WebExtensionManifest, WebExtensionQuestion, WebExtensionStatus, WebExtensionTabAction,
    EXTENSION_SCHEME, WEB_EXTENSION_POPUP_LAYER,
};
pub use field_edit::{FIELD_EDIT_LAYER, FIELD_EDIT_NORMAL_LAYER};
pub use seal::FileSeal;

/// A page's title, and a terminal's, names a buffer with at most this many characters
/// (SEC-0101).
pub(crate) const TITLE_CHARS_MAX: usize = 200;

/// The context layer of a buffer that shows a web page, in any input state.
pub const WEB_LAYER: &str = "web";
/// The web page layer of evil's normal state.
pub const WEB_NORMAL_LAYER: &str = "web/normal";
/// The web page layer of evil's visual state: the keys that move the page's selection.
pub const WEB_VISUAL_LAYER: &str = "web/visual";
/// The web page layer when evil is off and the page does not have the keyboard.
pub const WEB_EMACS_LAYER: &str = "web/emacs";
/// The keys edom keeps while the page has the keyboard. Every other key goes to the page.
pub const WEB_INSERT_LAYER: &str = "web/insert";
/// The one key edom keeps while a page has every key ([`Editor::web_passthrough`]).
pub const WEB_PASSTHROUGH_LAYER: &str = "web/passthrough";
/// On while link hints are shown: the label keys.
pub const WEB_HINT_LAYER: &str = "web-hint";
/// Precedence of the web page layers: above the layers of any page.
pub const WEB_PRECEDENCE: i32 = NODE_PRECEDENCE + 10;
/// Precedence of [`WEB_HINT_LAYER`].
pub const WEB_HINT_PRECEDENCE: i32 = NODE_PRECEDENCE + 20;

/// The most characters of a URL or title a page buffer is named after (R145).
pub const PAGE_NAME_MAX: usize = 200;

/// How long a snapshot asked for may take before it is asked for again (R148).
const RESYNC_AGAIN: Duration = Duration::from_millis(2000);

/// The most bytes of one page's messages that wait for the mirror thread (R147).
const MIRROR_WAITING_MAX: usize = 4 * MIRROR_MAX_MESSAGE;
/// The command a key resolves to when it belongs to the page.
pub const WEB_PASS_KEY: &str = "web-pass-key";
/// The attribute of a mirrored element that holds the id the page's script gave it.
pub const WEB_ID_ATTR: &str = "edom-id";
/// Setting this attribute of a mirrored element to `click` or `focus` asks the page to
/// click or focus the element. It is never an attribute of a node.
pub const WEB_DO_ATTR: &str = "edom-do";
/// The script a host injects into every page, at document start, in a world of its own.
pub const USER_SCRIPT: &str = include_str!("web/edom.js");

/// The smallest and largest size a page is shown at, in percent, and the steps between.
pub const WEB_ZOOM_MIN: u32 = 30;
pub const WEB_ZOOM_MAX: u32 = 500;
const WEB_ZOOM_STEPS: [u32; 15] = [
    30, 50, 67, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

/// How the reader's article is set: a column of comfortable width in the middle.
const READER_STYLE: &str =
    "max-width: 42em; margin: 0 auto; padding: 1.5em 1em 4em; font-size: 18px; line-height: 1.6";

// Write `text` as HTML text or as the value of a double-quoted attribute.
use crate::text::push_escaped_html as escape_html;

/// Whether a script of the document committed from `committed` (`None`: none yet) may say
/// its address is `url`: the same origin; while the committed document has no origin of
/// its own (`about:blank`, a `file:` document) or none has committed, only an address of
/// the origin of `opener`, the page that opened the view (an `about:blank` window its
/// opener writes into takes the opener's address); with no opener, none
/// (spec/web/browser-security.md#R59, #R82).
fn script_may_say(committed: Option<&Url>, opener: Option<&Url>, url: &Url) -> bool {
    match committed.map(Url::origin) {
        Some(origin) if origin.is_tuple() => origin == url.origin(),
        _ => opener.is_some_and(|opener| {
            let origin = opener.origin();
            origin.is_tuple() && origin == url.origin()
        }),
    }
}

/// The script's bounds, which the editor's side relies on. Kept in step with `edom.js`:
/// the elements and texts of one message (closes not counted). The mirror thread drops a
/// message that holds more.
pub const MIRROR_MAX_NODES: usize = 20_000;
/// A message from the script longer than this is dropped unread.
pub const MIRROR_MAX_MESSAGE: usize = 8 * 1024 * 1024;
/// How deep a mirror's elements may nest: the mirror thread drops a message whose items
/// nest deeper (spec/web/browser#R183).
pub const MIRROR_MAX_DEPTH: usize = 512;
/// The most visits a page records by script moves (`history.pushState`) in one document
/// (spec/web/browser.md#R177).
pub const SCRIPT_MOVE_VISITS: u32 = 20;

/// How many of the documents a page's mirror was of before are remembered as old.
const RETIRED_DOCS: usize = 16;

/// The mirror thread builds recursively, as deep as the mirrored page nests.
const MIRROR_THREAD_STACK: usize = 32 * 1024 * 1024;

/// An Edit menu action for a page ([`WebCommand::Edit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebEdit {
    Copy,
    Cut,
    Paste,
    SelectAll,
}

/// What the editor asks of the host's web views. Taken with [`Editor::take_web_commands`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebCommand {
    /// Load `url` in the page's view, making the view first if the page has none, with
    /// the data store of `profile` ([`crate::WEB_PROFILES`], WV-0025).
    Open {
        buffer: BufferId,
        url: String,
        profile: String,
    },
    /// Say what `profile`'s store holds, per site, with [`Editor::web_site_data`].
    FetchSiteData {
        profile: String,
    },
    /// Remove what `profile`'s store holds for `site` (a host or registrable domain), or
    /// for every site, and say so with [`Editor::web_site_data_cleared`].
    ClearSiteData {
        profile: String,
        site: Option<String>,
    },
    /// Go `steps` entries forward in the view's own history (back if negative).
    Go {
        buffer: BufferId,
        steps: i64,
    },
    Reload {
        buffer: BufferId,
    },
    /// Load the page again from the server, without what the view has cached
    /// (`reloadFromOrigin`, WV-0041).
    ReloadFromOrigin {
        buffer: BufferId,
    },
    /// Copy, cut, paste or select all in the page, as the Edit menu does: the page's
    /// selection or focused field, with the system pasteboard.
    Edit {
        buffer: BufferId,
        action: WebEdit,
    },
    Stop {
        buffer: BufferId,
    },
    /// The buffer is gone: destroy its view.
    Close {
        buffer: BufferId,
    },
    /// Evaluate `script` in the page, in the world of [`USER_SCRIPT`]. Nothing comes back.
    /// WebKit runs it as a user gesture, so it is sent only as the direct effect of the
    /// owner's key, click or command on that page (spec/web/browser-security.md#R7).
    Eval {
        buffer: BufferId,
        script: String,
    },
    /// Tell the page's script `message` (a JSON array: a name and its arguments) through
    /// the channel it waits on, the reply to a message it posted, which gives the page no
    /// user activation (spec/web/browser-security.md#R7). The host keeps messages for a
    /// view until its script waits.
    Tell {
        buffer: BufferId,
        message: String,
    },
    /// Find `text` with the web view's own find, which selects and scrolls to the match.
    Find {
        buffer: BufferId,
        text: String,
        backwards: bool,
    },
    /// Show the page at `percent` of its natural size (100 is unzoomed).
    Zoom {
        buffer: BufferId,
        percent: u32,
    },
    /// These are the content rule lists of every view from now on, those that exist and
    /// those made later; an empty set removes all rules. Not about one buffer. The host
    /// compiles each list, or finds it compiled under its id, attaches it to the views
    /// whose site the blocker applies to ([`Editor::blocker_applies`]) and answers with
    /// [`Editor::web_rule_list_event`] (`crate::blocker`).
    SetRuleLists {
        lists: Vec<crate::blocker::RuleList>,
    },
    /// A key that scrolls the page line by line went down (`pressed`) or came up: the
    /// host scrolls the view down (or up) the way the view itself scrolls for a held
    /// arrow key, for as long as it is held. Only sent to a host that reports key
    /// releases ([`Editor::set_key_releases`]). `repeat` marks a press that is the
    /// keyboard repeating the key.
    /// Give the page a press and a release of `chord`, as if typed, whoever has the
    /// keyboard: ESC in normal state (WV-0062).
    Key {
        buffer: BufferId,
        chord: KeyChord,
    },
    KeyScroll {
        buffer: BufferId,
        down: bool,
        pressed: bool,
        repeat: bool,
    },
    /// Open `url` (`http:` or `https:`) in another application, the browser whose bundle
    /// identifier is `application`: only ever the owner's
    /// `web-browse-with-external-browser` (spec/web/browser-security.md#R103). The host
    /// says with [`Editor::set_message`] when it could not.
    OpenExternally {
        url: String,
        application: String,
    },
    /// The answer to a question a page asked ([`Editor::web_question`]); `None` refuses.
    Answer {
        request: u64,
        answer: Option<WebAnswer>,
    },
    /// What the host's Safari web extension controllers are to do ([`extensions`]).
    Extension(WebExtensionCommand),
    /// The certificates the owner pinned for local hosts of `profile`: (host, SHA-256 in
    /// hex). Replaces what the profile had ([`certs`], SEC-0076).
    SetCertificatePins {
        profile: String,
        pins: Vec<(String, String)>,
    },
    /// Download the next PDF the page's main frame would show instead of showing it, and
    /// report it as [`WebEvent::Downloaded`] (`on`), or show PDFs again ([`download`]).
    CapturePdf {
        buffer: BufferId,
        on: bool,
    },
    /// Fetch `url` with the page's data store for edom's own PDF view, which the owner
    /// asked for (`web-pdf-open`): the host reports it as a PDF the page went to
    /// ([`Editor::pdf_arrived`]), or that it failed. A PDF a page goes to is otherwise
    /// shown by WebKit's own viewer and never parsed in edom's process
    /// (spec/web/browser-security.md#R22).
    OpenPdf {
        buffer: BufferId,
        url: String,
    },
}

/// Where a web view is in a navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebPhase {
    Started,
    /// The new document has begun to arrive: the URL is the new page's.
    Committed,
    Finished,
    /// Nothing began or ended; the state is reported because it may have changed.
    Changed,
}

/// What a host reports about the web view of a page buffer ([`Editor::web_event`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebEvent {
    State {
        phase: WebPhase,
        url: Option<String>,
        title: Option<String>,
        loading: bool,
        /// The view's history, oldest first, and which entry is shown. The view owns it.
        history: Vec<String>,
        index: usize,
    },
    Failed {
        url: Option<String>,
        message: String,
        /// The `NSURLErrorDomain` code of the failure, if it was one: HTTPS first falls
        /// back to `http:` only after a failure to connect, never after a TLS failure
        /// ([`bar`]).
        code: Option<i64>,
    },
    /// A string the injected script posted.
    Message(String),
    /// The answer to a [`WebCommand::Find`].
    Found(bool),
    /// The process that ran the page ended.
    Terminated,
    /// How far the view has come in loading the page, in thousandths (WebKit's estimate).
    Progress(u16),
    /// How the document shown arrived: whether everything in it came over a secure
    /// connection, and, if it came over TLS, the subject of each certificate of the
    /// server's chain, leaf first. The host's view has checked the chain: a document whose
    /// certificate it does not trust is not shown at all. Reported after every state but
    /// that of a navigation starting, and again when insecure content arrives.
    Security {
        only_secure: bool,
        certificates: Option<Vec<String>>,
    },
    /// A navigation to a local or private `host` failed on a certificate WebKit does not
    /// trust: its SHA-256 (hex) and subject. The owner is asked whether to pin it
    /// ([`certs`]); for a public host nothing happens.
    UntrustedCertificate {
        host: String,
        fingerprint: String,
        subject: String,
    },
    /// The page closed its own window (`window.close()`), which only a window a script
    /// opened may do ([`Editor::web_popup`]).
    Closed,
    /// The view downloaded a response (one it could not show, an attachment, or a PDF
    /// asked for with [`WebCommand::CapturePdf`]) to a temporary file, which the editor
    /// now owns ([`download`]).
    Downloaded(WebDownload),
    /// A download failed.
    DownloadFailed {
        url: Option<String>,
        message: String,
    },
}

/// One labelled element while hints are shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebHint {
    pub label: String,
    /// The element's id in the page.
    pub id: u32,
    /// `link`, `field` or `button`.
    pub kind: String,
    /// A link's target, or what the element says.
    pub text: String,
}

/// What the mirror of a page has cost, for measurements and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MirrorStats {
    pub snapshots: u64,
    pub patches: u64,
    /// Messages dropped: too long, not understood, or about a document no longer shown.
    pub dropped: u64,
    /// Nodes of the mirror now.
    pub nodes: usize,
    /// Whether the script cut the page short at its bounds.
    pub truncated: bool,
    /// Bytes of messages taken from the host.
    pub bytes: u64,
    /// Time on the editor's thread applying mirror updates: the last one, the longest, and
    /// all of them.
    pub last_apply: Duration,
    pub max_apply: Duration,
    pub total_apply: Duration,
}

/// What the core keeps for a buffer that a web view shows.
#[derive(Debug, Default)]
struct WebPage {
    /// The document the mirror is of, as the script names it.
    doc: Option<String>,
    /// Whether a snapshot of a document was applied since the view's last `Committed`:
    /// until then the mirror's ids may be another document's, and nothing that names one
    /// is sent (spec/web/browser.md#R174).
    current: bool,
    /// The document the mirror was of at the last `Committed`: a late snapshot of it does
    /// not make the mirror current.
    left_doc: Option<String>,
    /// Visits recorded by script moves since the last `Committed`, at most
    /// [`SCRIPT_MOVE_VISITS`] (spec/web/browser.md#R177).
    script_moves: u32,
    /// The documents the mirror was of before, the latest last, at most
    /// [`RETIRED_DOCS`]: older than any document after them, even one named in the same
    /// millisecond.
    retired: Vec<String>,
    /// The tree's change sequence when the mirror was last brought in line with the page.
    seq: u64,
    /// The mirror's elements by the ids the page gave them.
    index: HashMap<u32, NodeId>,
    /// With evil off: the page has the keyboard.
    typing: bool,
    /// The page was given the keyboard because a text field got the focus, and loses it
    /// when the field does.
    auto: bool,
    /// The field that has the page's focus is a secret's (spec/web/browser-security.md#R6),
    /// as the page's script last said.
    focus_secret: bool,
    /// The page has every key but the ones of [`WEB_PASSTHROUGH_LAYER`]: `ESC`, the
    /// Command chords and `M-x` go to it too. For pages that are applications or games.
    passthrough: bool,
    /// The page was given ESC's normal state but keeps its own focus (WV-0062): the web
    /// view stays first responder, so a field or a menu the page shows over itself stays
    /// open, and keys reach the editor all the same. A second ESC goes to the page.
    focus_kept: bool,
    /// Which entry of its history the view last said it shows.
    view_at: usize,
    /// The entry the view was asked to go to and has not arrived at yet.
    going_to: Option<usize>,
    stats: MirrorStats,
    /// When a snapshot was last asked for (`resync()`) and none has come since (R148).
    resync_asked: Option<Instant>,
    /// Bytes of this page's messages sent to the mirror thread and not built yet (R147).
    waiting: usize,
    /// A message was dropped for [`MIRROR_WAITING_MAX`]: a snapshot is asked for once
    /// fewer than half of that wait.
    resync_when_drained: bool,
    /// Why the last message that was dropped was not understood.
    last_error: Option<String>,
    /// The size the page is shown at, in percent of its natural size; 0 until it is set.
    zoom: u32,
    /// The view's estimate of how far the load has come, in thousandths.
    progress: u16,
    /// What the view last said about the security of the document shown
    /// ([`WebEvent::Security`]); `None` until it has, for each new document.
    security: Option<(bool, Option<Vec<String>>)>,
    /// HTTPS first (P-03): the `http:` URL to load if the `https:` one this page was sent to
    /// in its place fails.
    fallback: Option<Url>,
    /// The page's own navigation was upgraded: its fallback is the page's navigation too
    /// (spec/web/browser-security.md#R19).
    fallback_by_page: bool,
    /// A page-started navigation's `https:` URL, waiting for a snapshot of the document to
    /// tell it to (R61): never loaded as edom's own; and when it started to wait. It waits
    /// at most [`UPGRADE_WAIT`]: a document that sends no snapshot (WebKit's PDF, image
    /// and text documents) would keep it forever (R75).
    upgrade_waiting: Option<(Url, Instant)>,
    /// When this page last opened windows (`window.open`, `target=_blank`), oldest
    /// first, and when it was last said that one was refused (R93).
    windows_opened: std::collections::VecDeque<Instant>,
    windows_refused_said: Option<Instant>,
    /// Where the page's last folder upload was, where the next starts (R84).
    upload_dir: Option<std::path::PathBuf>,
    /// When the title last renamed the buffer, newest last, within the last second (R78).
    title_times: std::collections::VecDeque<Instant>,
    /// A title that came while there was no room for it, applied once there is.
    title_waiting: Option<String>,
    /// When the view last committed a document: one that has sent no snapshot for
    /// [`UPGRADE_WAIT`] since is taken to send none (R75).
    committed_at: Option<Instant>,
    /// The owner asked the page to start a selection (`visual`), which may answer that it
    /// has no cursor in view (R63).
    visual_asked: bool,
    /// The owner's yanks of the page's selection not answered yet (R63).
    yanks_asked: u8,
    /// The page that opened this one as a window of its own ([`Editor::web_popup`]).
    opener: Option<BufferId>,
    /// A load the core sent the view, which its next main-frame navigation is ([`nav`]).
    owner_load: Option<nav::OwnerLoad>,
    /// When this page last opened buffers by Command-click, oldest first (R33).
    new_buffers: std::collections::VecDeque<Instant>,
    /// Links the owner opened in buffers of their own from this page, as windows the page
    /// opens (R100), whose windows have not come yet.
    owner_opens: std::collections::VecDeque<OwnerOpen>,
    /// This page is a link the owner opened in a buffer of its own, sent over `https:`
    /// first: if that fails, the `http:` link is not loaded as edom's but opened again by
    /// the owner (R100).
    reopen_on_fallback: bool,
    /// The URL the main frame was last let go to, until a document commits: a redirect
    /// comes from there ([`nav`]).
    provisional: Option<Url>,
}

/// A link the owner opened in a buffer of its own from a page (Command-click, `F`, the yes
/// to the network question for one): the page was told to open it as a window
/// ([`Editor::web_open_as_page`]), which [`Editor::web_popup`] takes as the owner's.
#[derive(Debug, Clone)]
struct OwnerOpen {
    /// The URL the page was told to open.
    url: Url,
    /// Whether the buffer is shown (Command-Shift-click) or left behind.
    show: bool,
    /// The `http:` link, when `url` is its `https:` upgrade.
    fallback: Option<Url>,
    at: Instant,
}

/// How long a link the owner opened waits for its window (R100).
const OWNER_OPEN_WAIT: Duration = Duration::from_secs(5);

/// What hints label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HintsFor {
    /// What can be clicked: a label clicks it.
    Clicking,
    /// Links: a label opens the link in a page buffer of its own, in the page's profile,
    /// and the page stays shown (`F`).
    NewBuffer,
    /// The lines of text in view: a label puts the page's cursor at the start of one,
    /// and with `select` goes on to visual state there (`Some(true)` by lines).
    Marks { select: Option<bool> },
}

#[derive(Debug)]
struct Hinting {
    buffer: BufferId,
    /// What the labels are on, and so what typing one does.
    what: HintsFor,
    typed: String,
    /// `None` until the page has answered.
    hints: Option<Vec<WebHint>>,
    /// The document the hints are of: what choosing one names (R174).
    doc: String,
}

/// One subtree of a patch: the element of the page it replaces, the nodes that replace
/// it, and the ids the page gave their elements.
struct Part {
    target: u32,
    /// The node the mirror thread takes the element to be now, and its parent.
    old: NodeId,
    parent: NodeId,
    fragment: Fragment,
    index: Vec<(u32, NodeId)>,
}

/// The mirror thread's own description of a page's mirror: enough of each node to project
/// the page ([`Nodes`]), under the ids the nodes have in the tree. With it a patch comes
/// to the editor's thread with the whole page's new text and projection already made,
/// and applying it costs what the patch is, not what the page is.
struct Shadow {
    doc: String,
    top: NodeId,
    nodes: HashMap<NodeId, ShadowNode>,
    /// The elements by the ids the page gave them, each with its parent.
    places: HashMap<u32, (NodeId, Option<NodeId>)>,
    /// How deep each element is, the top at 1: a patch counts from where it goes, not
    /// from 0 (spec/web/browser.md#R183).
    depths: HashMap<NodeId, usize>,
}

enum ShadowNode {
    Text(String),
    Element {
        name: String,
        hidden: bool,
        link: bool,
        children: Vec<NodeId>,
    },
}

impl Nodes for Shadow {
    fn see(&self, id: NodeId) -> Option<Seen<'_>> {
        Some(match self.nodes.get(&id)? {
            ShadowNode::Text(text) => Seen::Text(TextOf::Str(text)),
            ShadowNode::Element {
                name,
                hidden,
                link,
                children,
            } => Seen::Element {
                name,
                hidden: *hidden,
                link: *link,
                children,
            },
        })
    }
}

impl Shadow {
    fn of(doc: &str, fragment: &Fragment) -> Shadow {
        let mut shadow = Shadow {
            doc: doc.to_owned(),
            top: fragment.top(),
            nodes: HashMap::with_capacity(fragment.len()),
            places: HashMap::new(),
            depths: HashMap::new(),
        };
        shadow.add(fragment, None);
        shadow
    }

    /// Take in the nodes of `fragment`, whose top goes below `parent`. Returns how deep
    /// its deepest element is in the mirror.
    fn add(&mut self, fragment: &Fragment, parent: Option<NodeId>) -> usize {
        let mut deepest = 0;
        for node in fragment.iter() {
            let seen = match (node.as_text(), node.element()) {
                (Some(text), _) => ShadowNode::Text(text.text()),
                (None, Some(element)) => {
                    // Parents come before their children.
                    let depth = node
                        .parent()
                        .or(parent)
                        .and_then(|up| self.depths.get(&up))
                        .map_or(1, |up| up + 1);
                    self.depths.insert(node.id(), depth);
                    deepest = deepest.max(depth);
                    if let Some(id) = element.attr(WEB_ID_ATTR).and_then(|id| id.parse().ok()) {
                        self.places
                            .insert(id, (node.id(), node.parent().or(parent)));
                    }
                    ShadowNode::Element {
                        name: element.local_name().to_owned(),
                        hidden: element.attr("hidden").is_some(),
                        link: element.role() == Some(Role::Link),
                        children: node.children().to_vec(),
                    }
                }
                (None, None) => continue,
            };
            self.nodes.insert(node.id(), seen);
        }
        deepest
    }

    /// Forget `node` and everything below it, with the places of the elements among them.
    fn remove(&mut self, node: NodeId) {
        let mut gone = std::collections::HashSet::new();
        let mut stack = vec![node];
        while let Some(next) = stack.pop() {
            gone.insert(next);
            self.depths.remove(&next);
            if let Some(ShadowNode::Element { children, .. }) = self.nodes.remove(&next) {
                stack.extend(children);
            }
        }
        // Not only the top's: an element below it with an id of its own would otherwise
        // keep a place pointing at a node that is gone, for as long as the page lives.
        self.places.retain(|_, (id, _)| !gone.contains(id));
    }

    /// Put `new` where `old` is among the children of `parent`.
    fn replace_child(&mut self, parent: NodeId, old: NodeId, new: NodeId) -> bool {
        let Some(ShadowNode::Element { children, .. }) = self.nodes.get_mut(&parent) else {
            return false;
        };
        match children.iter_mut().find(|child| **child == old) {
            Some(child) => {
                *child = new;
                true
            }
            None => false,
        }
    }
}

/// A message from a page's script, parsed and built off the editor's thread.
enum Built {
    Snapshot {
        doc: String,
        truncated: bool,
        form: RenderedForm,
        index: HashMap<u32, NodeId>,
    },
    Patch {
        doc: String,
        parts: Vec<Part>,
        /// The page's projection and text with the parts in place. `None` when the mirror
        /// thread could not place the patch: the page is asked to start over.
        text: Option<(Projection, ropey::Rope)>,
    },
    Meta {
        doc: String,
        url: String,
        title: String,
    },
    Focus {
        doc: String,
        editable: bool,
        user: bool,
        secret: bool,
    },
    Hints {
        doc: String,
        hints: Vec<WebHint>,
    },
    /// A chosen hint's element was no longer where it was labelled: nothing was activated
    /// (spec/web/browser-security.md#R8).
    Moved {
        doc: String,
    },
    /// The page's answer about its selection: `text` is what `y` copied, or, with `found`
    /// false, the page had no text in view to start a selection at.
    Selection {
        doc: String,
        found: bool,
        text: String,
    },
    /// The field that has the page's focus, to edit in a buffer ([`field_edit`]).
    Field {
        doc: String,
        id: u32,
        kind: String,
        label: String,
        value: String,
    },
    /// Whether the page wrote a buffer's text into field `id`.
    Written {
        doc: String,
        id: u32,
        ok: bool,
    },
    Stats(String),
    Bad(String),
}

struct Job {
    buffer: BufferId,
    /// A message of the page's script, or `None` when the page is gone.
    text: Option<String>,
    ids: Option<NodeIds>,
    waker: Option<BackgroundWaker>,
}

type Inbox = Arc<Mutex<Vec<(BufferId, usize, Built)>>>;

pub(crate) struct WebPages {
    /// The host shows web pages.
    host: bool,
    pages: HashMap<BufferId, WebPage>,
    commands: Vec<WebCommand>,
    pass_key: Arc<str>,
    worker: Option<Sender<Job>>,
    inbox: Inbox,
    hinting: Option<Hinting>,
    /// The page and document of the hint the owner last chose, until the page says its
    /// element moved: the one word of that kind the core takes (browser-security R58).
    hint_chosen: Option<(BufferId, String)>,
    last_find: Option<String>,
    /// The finds sent and not yet answered, oldest first: a view answers its finds in the
    /// order they were sent, so each answer is told the text it was for.
    finds: Vec<(BufferId, String)>,
    /// The host says when keys come up ([`Editor::set_key_releases`]).
    releases: bool,
    /// The key that is scrolling a page while it is held, and which way.
    scroll_key: Option<(BufferId, KeyChord, bool)>,
    /// What the script last said about itself ([`Editor::web_script_report`]).
    report: Option<String>,
    /// (profile, host) of hosts loaded over `http:` this run after their `https:` address
    /// failed: a local host's fallback, or the owner's yes to HTTPS-only's question
    /// (decision 0190). They are loaded over `http:` without trying again in that profile,
    /// never in another ([`bar`]); nothing of it is kept between runs.
    http_hosts: std::collections::HashSet<(String, String)>,
    /// (profile, digest of the host) of every page that arrived over `https:`, kept
    /// between runs: HTTPS first never falls back to `http:` for them ([`bar`],
    /// SEC-0054). Digests salted with [`WebPages::https_salt`], so that the file is no
    /// list of the sites visited (spec/web/browser-security.md#R27).
    https_hosts: std::collections::BTreeSet<(String, String)>,
    /// The salt of the digests in [`WebPages::https_hosts`], hex; made when first needed.
    https_salt: Option<String>,
    https_file: Option<std::path::PathBuf>,
    /// What pages ask of the owner, and the permissions granted ([`ask`]).
    asks: ask::WebAsks,
    /// Safari web extensions ([`extensions`]).
    ext: extensions::WebExtensions,
    /// Fields of pages edited in buffers ([`field_edit`]).
    fields: field_edit::FieldEdits,
    /// The reader buffers made from pages (`web-reader`): each is read as the page it was
    /// made from, and kept in that page's profile (spec/web/browser-security.md#R44).
    pub(crate) readers: std::collections::HashSet<BufferId>,
    /// What seals the files of extensions and permissions ([`seal`]).
    seal: seal::Seal,
    /// Whether the owner was told that this run keeps grants and trust in memory, having
    /// no key to check their files with (spec/security/grants-trust.md#R43).
    no_seal_said: bool,
    /// Certificates the owner pinned for local hosts ([`certs`]).
    certs: certs::CertPins,
    /// Where downloads go, and the pages whose next PDF is waited for ([`download`]).
    downloads: download::Downloads,
    /// The version of the host's WebKit, which `web-page-info` says (R39).
    engine_version: Option<String>,
    /// (profile, origin, host): a public origin the owner let open a local host for the
    /// run ([`nav`], spec/web/browser-security.md#R21).
    local_allowed: std::collections::HashSet<(String, String, String)>,
}

impl Default for WebPages {
    fn default() -> WebPages {
        WebPages {
            host: false,
            pages: HashMap::new(),
            commands: Vec::new(),
            pass_key: Arc::from(WEB_PASS_KEY),
            worker: None,
            inbox: Arc::default(),
            hinting: None,
            hint_chosen: None,
            last_find: None,
            finds: Vec::new(),
            releases: false,
            scroll_key: None,
            report: None,
            http_hosts: std::collections::HashSet::new(),
            https_hosts: std::collections::BTreeSet::new(),
            https_salt: None,
            https_file: None,
            asks: ask::WebAsks::default(),
            ext: extensions::WebExtensions::default(),
            fields: field_edit::FieldEdits::default(),
            readers: std::collections::HashSet::new(),
            seal: seal::Seal::default(),
            no_seal_said: false,
            certs: certs::CertPins::default(),
            downloads: download::Downloads::default(),
            engine_version: None,
            local_allowed: std::collections::HashSet::new(),
        }
    }
}

impl WebPages {
    pub(crate) fn push(&mut self, command: WebCommand) {
        self.commands.push(command);
    }

    pub(crate) fn has(&self, buffer: BufferId) -> bool {
        self.pages.contains_key(&buffer)
    }

    /// The buffer is gone.
    pub(crate) fn forget(&mut self, buffer: BufferId) {
        self.fields.forget(buffer);
        self.readers.remove(&buffer);
        self.downloads.forget(buffer);
        for request in self.asks.forget(buffer) {
            self.commands.push(WebCommand::Answer {
                request,
                answer: None,
            });
        }
        if self.pages.remove(&buffer).is_some() {
            self.commands.push(WebCommand::Close { buffer });
            if let Some(worker) = &self.worker {
                let _ = worker.send(Job {
                    buffer,
                    text: None,
                    ids: None,
                    waker: None,
                });
            }
        }
        if self.hinting.as_ref().is_some_and(|h| h.buffer == buffer) {
            self.hinting = None;
        }
        if self.hint_chosen.as_ref().is_some_and(|(b, _)| *b == buffer) {
            self.hint_chosen = None;
        }
    }
}

fn web_error(message: impl Into<String>) -> WireError {
    WireError::new(PAGE_ERROR, message)
}

/// Why an element of the mirror cannot be acted on: the view has committed another
/// document, whose snapshot has not been applied (spec/web/browser.md#R174).
pub(crate) const SHOWN_ANOTHER: &str = "The page has shown another document since";

/// `text` as a JavaScript string literal.
pub(crate) fn js_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' || c == '<' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ----- messages --------------------------------------------------------------------------

/// The trees a flat list of items describes: `(o ID "name" "attr" "value" ...)` opens an
/// element, the symbol `c` closes one, a string is text. Elements left open at the end
/// (a message cut at its bounds) are closed. Each element comes with the id the page gave
/// it, which is also put in its [`WEB_ID_ATTR`] attribute.
fn decode_items(items: &[Sexp]) -> Result<Vec<NodeSpec>, String> {
    type Open = (String, Vec<(String, String)>, Vec<NodeSpec>);
    let mut roots: Vec<NodeSpec> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    let close = |open: &mut Vec<Open>, roots: &mut Vec<NodeSpec>| {
        if let Some((name, attrs, children)) = open.pop() {
            let element = NodeSpec::Element {
                name,
                attrs,
                children,
            };
            match open.last_mut() {
                Some(parent) => parent.2.push(element),
                None => roots.push(element),
            }
        }
    };
    for item in items {
        match item {
            Sexp::Str(text) => {
                let text = NodeSpec::Text(text.clone());
                match open.last_mut() {
                    Some(parent) => parent.2.push(text),
                    None => roots.push(text),
                }
            }
            Sexp::Sym(name) if name == "c" => {
                if open.is_empty() {
                    return Err("an element is closed that was not opened".to_owned());
                }
                close(&mut open, &mut roots);
            }
            Sexp::List(parts) => {
                let [Sexp::Sym(o), Sexp::Int(id), Sexp::Str(name), rest @ ..] = parts.as_slice()
                else {
                    return Err("an element needs an id and a name".to_owned());
                };
                if o != "o" || rest.len() % 2 != 0 || u32::try_from(*id).is_err() {
                    return Err("an element is not well formed".to_owned());
                }
                let mut attrs = vec![(WEB_ID_ATTR.to_owned(), id.to_string())];
                for pair in rest.chunks(2) {
                    let [Sexp::Str(attr), Sexp::Str(value)] = pair else {
                        return Err("attributes are strings".to_owned());
                    };
                    // The id attribute is ours; a page cannot set it.
                    if attr != WEB_ID_ATTR {
                        attrs.push((attr.clone(), value.clone()));
                    }
                }
                // See spec/web/browser#R183.
                if open.len() >= MIRROR_MAX_DEPTH {
                    return Err(format!("elements nest more than {MIRROR_MAX_DEPTH} deep"));
                }
                open.push((name.clone(), attrs, Vec::new()));
            }
            _ => return Err("an item is an element, a text or a close".to_owned()),
        }
    }
    while !open.is_empty() {
        close(&mut open, &mut roots);
    }
    Ok(roots)
}

/// How many elements and texts `items` holds: what [`MIRROR_MAX_NODES`] bounds.
fn item_count(items: &[Sexp]) -> usize {
    items
        .iter()
        .filter(|item| !matches!(item, Sexp::Sym(name) if name == "c"))
        .count()
}

/// The refusal of a message with more items than [`MIRROR_MAX_NODES`].
fn too_many_items(count: usize) -> Option<Built> {
    (count > MIRROR_MAX_NODES).then(|| {
        Built::Bad(format!(
            "a message holds {count} items, more than {MIRROR_MAX_NODES}"
        ))
    })
}

/// The ids the page gave the elements of `fragment`, with the nodes they became.
fn index_of(fragment: &Fragment) -> Vec<(u32, NodeId)> {
    fragment
        .iter()
        .filter_map(|node| {
            let id = node.element()?.attr(WEB_ID_ATTR)?.parse().ok()?;
            Some((id, node.id()))
        })
        .collect()
}

/// Parse a message of the script and build what it describes. This is the part of a
/// mirror update whose cost grows with the page; it runs on the mirror thread.
fn build(text: &str, ids: &NodeIds, shadow: &mut Option<Shadow>) -> Built {
    let parsed = match Sexp::parse(text) {
        Ok(parsed) => parsed,
        Err(error) => return Built::Bad(error.to_string()),
    };
    let Some([Sexp::Sym(kind), Sexp::Str(doc), rest @ ..]) = parsed.as_list() else {
        return Built::Bad("a message is a list of a kind, a document and the rest".to_owned());
    };
    let doc = doc.clone();
    match (kind.as_str(), rest) {
        ("snap", [Sexp::Int(truncated), items @ ..]) => {
            if let Some(refused) = too_many_items(item_count(items)) {
                return refused;
            }
            let mut roots = match decode_items(items) {
                Ok(roots) => roots,
                Err(error) => return Built::Bad(error),
            };
            if roots.len() != 1 || !matches!(roots[0], NodeSpec::Element { .. }) {
                return Built::Bad("a snapshot is one element".to_owned());
            }
            let form = RenderedForm::build(ids, roots.remove(0), Authority::Mirrored);
            let index = index_of(form.fragment()).into_iter().collect();
            *shadow = Some(Shadow::of(&doc, form.fragment()));
            Built::Snapshot {
                doc,
                truncated: *truncated != 0,
                form,
                index,
            }
        }
        ("patch", parts) => {
            let count = parts
                .iter()
                .filter_map(Sexp::as_list)
                .map(|part| item_count(part.get(1..).unwrap_or_default()))
                .sum();
            if let Some(refused) = too_many_items(count) {
                return refused;
            }
            let lost = |shadow: &mut Option<Shadow>| {
                // What is known of the page is no longer to be trusted.
                *shadow = None;
                Built::Patch {
                    doc: doc.clone(),
                    parts: Vec::new(),
                    text: None,
                }
            };
            let Some(known) = shadow.as_mut().filter(|shadow| shadow.doc == doc) else {
                return lost(shadow);
            };
            let mut built = Vec::with_capacity(parts.len());
            for part in parts {
                let Some([Sexp::Int(target), items @ ..]) = part.as_list() else {
                    return Built::Bad("a patch names the element it replaces".to_owned());
                };
                let Ok(target) = u32::try_from(*target) else {
                    return Built::Bad("a patch names the element it replaces".to_owned());
                };
                let mut roots = match decode_items(items) {
                    Ok(roots) => roots,
                    Err(error) => return Built::Bad(error),
                };
                if roots.len() != 1 || !matches!(roots[0], NodeSpec::Element { .. }) {
                    return Built::Bad("a patch replaces an element by one element".to_owned());
                }
                // The top of the mirror is replaced by a snapshot, never by a patch.
                let Some((old, Some(parent))) = known.places.get(&target).copied() else {
                    return lost(shadow);
                };
                let fragment = Fragment::build(ids, roots.remove(0), Authority::Mirrored);
                let index = index_of(&fragment);
                known.remove(old);
                let deepest = known.add(&fragment, Some(parent));
                if !known.replace_child(parent, old, fragment.top()) {
                    return lost(shadow);
                }
                // Within the bound counted from the mirror's top, not from the element
                // replaced: else patch after patch deepens the mirror without end. It does
                // not fit, and the snapshot asked for is bounded by itself (R183).
                if deepest > MIRROR_MAX_DEPTH {
                    return lost(shadow);
                }
                built.push(Part {
                    target,
                    old,
                    parent,
                    fragment,
                    index,
                });
            }
            let projection = Projection::of_nodes(known, known.top);
            let rope = ropey::Rope::from_str(projection.text());
            Built::Patch {
                doc,
                parts: built,
                text: Some((projection, rope)),
            }
        }
        ("meta", [Sexp::Str(url), Sexp::Str(title)]) => Built::Meta {
            doc,
            url: url.clone(),
            title: title.clone(),
        },
        ("focus", [Sexp::Int(editable), Sexp::Int(user)]) => Built::Focus {
            doc,
            editable: *editable != 0,
            user: *user != 0,
            secret: false,
        },
        ("focus", [Sexp::Int(editable), Sexp::Int(user), Sexp::Int(secret)]) => Built::Focus {
            doc,
            editable: *editable != 0,
            user: *user != 0,
            secret: *editable != 0 && *secret != 0,
        },
        ("hints", items) => {
            let mut hints = Vec::with_capacity(items.len());
            for item in items {
                let Some([Sexp::Str(label), Sexp::Int(id), Sexp::Str(kind), Sexp::Str(text)]) =
                    item.as_list()
                else {
                    return Built::Bad("a hint is a label, an id, a kind and a text".to_owned());
                };
                let Ok(id) = u32::try_from(*id) else {
                    return Built::Bad("a hint names an element".to_owned());
                };
                hints.push(WebHint {
                    label: label.clone(),
                    id,
                    kind: kind.clone(),
                    text: text.clone(),
                });
            }
            Built::Hints { doc, hints }
        }
        ("moved", []) => Built::Moved { doc },
        ("sel", [Sexp::Int(found), Sexp::Str(text)]) => Built::Selection {
            doc,
            found: *found != 0,
            text: text.clone(),
        },
        ("field", [Sexp::Int(id), Sexp::Str(kind), Sexp::Str(label), Sexp::Str(value)]) => {
            let Ok(id) = u32::try_from(*id) else {
                return Built::Bad("a field names an element".to_owned());
            };
            Built::Field {
                doc,
                id,
                kind: kind.clone(),
                label: label.clone(),
                value: value.clone(),
            }
        }
        ("written", [Sexp::Int(id), Sexp::Int(ok)]) => {
            let Ok(id) = u32::try_from(*id) else {
                return Built::Bad("a field names an element".to_owned());
            };
            Built::Written {
                doc,
                id,
                ok: *ok != 0,
            }
        }
        ("stats", _) => Built::Stats(text.to_owned()),
        ("error", [Sexp::Str(message)]) => Built::Bad(format!("the page's script: {message}")),
        _ => Built::Bad(format!("no message of kind {kind} with these parts")),
    }
}

impl Built {
    /// How many nodes dropping this frees.
    fn nodes(&self) -> usize {
        match self {
            Built::Snapshot { form, .. } => form.len(),
            Built::Patch { parts, .. } => parts.iter().map(|part| part.fragment.len()).sum(),
            _ => 0,
        }
    }
}

fn mirror_thread(inbox: Inbox) -> Option<Sender<Job>> {
    let (sender, jobs) = channel::<Job>();
    std::thread::Builder::new()
        .name("edom-mirror".to_owned())
        .stack_size(MIRROR_THREAD_STACK)
        .spawn(move || {
            // What this thread knows of each page's mirror.
            let mut shadows: HashMap<BufferId, Option<Shadow>> = HashMap::new();
            for job in jobs {
                let (Some(text), Some(ids)) = (job.text, job.ids) else {
                    shadows.remove(&job.buffer);
                    continue;
                };
                let bytes = text.len();
                let built = build(&text, &ids, shadows.entry(job.buffer).or_default());
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((job.buffer, bytes, built));
                if let Some(waker) = job.waker {
                    waker();
                }
            }
        })
        .ok()?;
    Some(sender)
}

impl Page {
    /// Whether the host's web view shows this page, not the editor's own renderer.
    pub fn is_web(&self) -> bool {
        self.web
    }
}

impl Editor {
    // ----- the host ------------------------------------------------------------------------

    /// Say whether the host can show web pages in web views. With a host that can,
    /// `browse-url` of an `http:` or `https:` URL makes a page the host shows; without
    /// one (the default) every page is fetched and rendered by the editor itself.
    pub fn set_web_host(&mut self, on: bool) {
        self.browser.web.host = on;
    }

    /// Whether the host shows web pages ([`Editor::set_web_host`]).
    pub fn web_host(&self) -> bool {
        self.browser.web.host
    }

    /// Whether `buffer` shows a page that the host's web view draws.
    pub fn is_web_page(&self, buffer: BufferId) -> bool {
        self.browser.web.has(buffer)
    }

    /// The buffers that show web pages, in order of their ids.
    pub fn web_pages(&self) -> Vec<BufferId> {
        let mut pages: Vec<BufferId> = self.browser.web.pages.keys().copied().collect();
        pages.sort_unstable();
        pages
    }

    /// What the editor has asked of the host's web views since the last call, in order.
    pub fn take_web_commands(&mut self) -> Vec<WebCommand> {
        self.web_extensions_sync();
        std::mem::take(&mut self.browser.web.commands)
    }

    /// How many commands for the host are waiting, to come back to with
    /// [`Editor::web_commands_rewind`].
    pub(crate) fn web_commands_mark(&self) -> usize {
        self.browser.web.commands.len()
    }

    /// Forget the commands for the host issued since `mark`.
    pub(crate) fn web_commands_rewind(&mut self, mark: usize) {
        self.browser.web.commands.truncate(mark);
    }

    pub(crate) fn web_command(&mut self, command: WebCommand) {
        self.web_note_owner_load(&command);
        self.browser.web.commands.push(command);
    }

    fn web_eval(&mut self, buffer: BufferId, script: String) {
        self.web_command(WebCommand::Eval { buffer, script });
    }

    /// Tell the page's script something the core does by itself, through the channel that
    /// gives the page no activation ([`WebCommand::Tell`], spec/web/browser-security.md#R7).
    pub(crate) fn web_tell(&mut self, buffer: BufferId, parts: &[&str]) {
        let message = bar::tell(parts);
        self.web_command(WebCommand::Tell { buffer, message });
    }

    /// Ask the view of web page `buffer` to go to entry `target` of its history. The view
    /// goes by steps from where it is, and it may not have arrived where it was last sent
    /// (`H H` typed fast), so the steps are counted from where it last said it was.
    pub(crate) fn web_go(&mut self, buffer: BufferId, target: usize) {
        let Some(web) = self.browser.web.pages.get_mut(&buffer) else {
            return;
        };
        web.going_to = Some(target);
        let steps = target as i64 - web.view_at as i64;
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.at = target;
        }
        if steps != 0 {
            self.web_command(WebCommand::Go { buffer, steps });
        }
    }

    /// Whether a page of this host should show `url`: the host shows web pages and the
    /// URL is one a web view loads from the network.
    pub fn web_shows(&self, url: &Url) -> bool {
        self.browser.web.host && matches!(url.scheme(), "http" | "https")
    }

    /// Make `buffer`, a new page buffer, a page of the host's and ask for `url`.
    pub fn web_open(&mut self, buffer: BufferId, url: &Url) -> Result<(), WireError> {
        self.broker
            .net()
            .allows(url)
            .map_err(|error| web_error(error.message))?;
        self.browser.web.pages.entry(buffer).or_default();
        self.give_major_mode(buffer, crate::major_mode::WEB_MODE);
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.web = true;
            page.loading = Some(url.clone());
        }
        let profile = self.web_profile(buffer).to_owned();
        self.web_command(WebCommand::Open {
            buffer,
            url: url.to_string(),
            profile,
        });
        self.set_message(format!("Loading {}...", shown_url(url.as_str())));
        Ok(())
    }

    /// The view of web page `buffer` was closed for a new one (another profile): what the
    /// core knew of the old view's history and keyboard no longer holds.
    pub(crate) fn web_view_closed(&mut self, buffer: BufferId) {
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            web.view_at = 0;
            web.going_to = None;
        }
        self.web_leave_typing(buffer);
    }

    /// The host's web view of `buffer` wants to navigate to `url`. Returns whether it may.
    /// Every navigation of a web view passes here, whoever started it (a click in the
    /// page, a script, a redirect, back and forward), and from here through the network
    /// choke point's check ([`crate::net`]). A navigation that asks for a new window
    /// (`target=_blank`) is let through when its URL would be: the host then makes the
    /// window's view and asks for a page for it ([`Editor::web_popup`]), whose own
    /// navigation comes here again (P-04).
    pub fn web_navigation(
        &mut self,
        buffer: BufferId,
        url: &str,
        main_frame: bool,
        new_window: bool,
    ) -> bool {
        self.web_navigation_method(buffer, url, main_frame, new_window, "GET")
    }

    /// [`Editor::web_navigation`] of a request with HTTP method `method` (`GET`, `POST`,
    /// ...), as the view's navigation action says it.
    pub fn web_navigation_method(
        &mut self,
        buffer: BufferId,
        url: &str,
        main_frame: bool,
        new_window: bool,
        method: &str,
    ) -> bool {
        self.for_page(buffer, |ed| {
            ed.web_navigation_of(buffer, url, main_frame, new_window, method)
        })
    }

    fn web_navigation_of(
        &mut self,
        buffer: BufferId,
        url: &str,
        main_frame: bool,
        new_window: bool,
        method: &str,
    ) -> bool {
        if !self.is_web_page(buffer) {
            return false;
        }
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        // Another navigation of the main frame was on its way: this one is its server's
        // redirect, which no document shown started (spec/web/browser-security.md#R75).
        let before = self
            .browser
            .web
            .pages
            .get(&buffer)
            .and_then(|web| web.provisional.clone());
        let redirect = main_frame && !new_window && before.is_some();
        // See spec/web/browser-security#R21.
        let started = if main_frame {
            match self.web_navigation_reach(buffer, &parsed, new_window) {
                Some(started) => started,
                None => return false,
            }
        } else {
            nav::Started::Owner
        };
        if main_frame && !new_window {
            if let Some(refused) = self.web_https_first(buffer, &parsed, &started, method, redirect)
            {
                // Refused here, it is on its way nowhere: what was on its way still is.
                if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                    web.provisional = before;
                }
                return refused;
            }
        }
        let allowed = match parsed.scheme() {
            // A page may not show a document of its own making as a page of the top level:
            // a classic disguise (F-10). Edom never loads one itself, so every such
            // navigation is a page's. Frames inside a page may.
            "data" if main_frame => {
                self.set_message("Refused a page's navigation to a data: URL");
                false
            }
            "http" | "https" => match self.broker.net().allows(&parsed) {
                Ok(()) => true,
                Err(error) => {
                    self.set_message(error.message);
                    false
                }
            },
            // Documents a page makes for itself; nothing is fetched for them. A window
            // opened on `about:blank` is how a page writes into one it opened, and the only
            // `about:` URL a new window may have (WV-0032).
            "about" => !new_window || parsed.path() == "blank",
            "blob" => true,
            // An extension's own page: in a frame of any page (WebKit lets through only the
            // resources the extension says pages may load), as a page only in a buffer of
            // that extension's own pages, which are never mirrored (WV-0038). Not in a window a
            // page opens: that view would get edom's scripts; an extension opens its pages
            // with `tabs.create`.
            EXTENSION_SCHEME => {
                !new_window && (!main_frame || self.web_extension_navigation(buffer, &parsed))
            }
            "data" => !new_window,
            other => {
                if main_frame {
                    self.set_message(format!(
                        "Cannot open {}: no support for {}: URLs",
                        shown_url(url),
                        crate::unicode::shown_name(other, 64)
                    ));
                }
                false
            }
        };
        allowed
    }

    /// A link of web page `buffer` to `url` was clicked with Command: it opens in a page
    /// buffer of its own, in the page's profile, and `buffer` stays shown unless `show`
    /// (Command-Shift), as a browser opens a link in a background or a foreground tab.
    pub fn web_link_in_new_buffer(&mut self, buffer: BufferId, url: &str, show: bool) {
        // Its messages are a private page's too (spec/web/browser.md#R186).
        self.for_page(buffer, |ed| ed.web_link_in_new_buffer_of(buffer, url, show));
    }

    fn web_link_in_new_buffer_of(&mut self, buffer: BufferId, url: &str, show: bool) {
        if !self.is_web_page(buffer) {
            return;
        }
        // See spec/web/browser-security#R33.
        // At most NEW_BUFFERS_PER_WINDOW in NEW_BUFFERS_WINDOW from one page: a script's
        // clicks with Command cannot open buffer after buffer.
        let now = (self.monotonic)();
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            while web
                .new_buffers
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) > NEW_BUFFERS_WINDOW)
            {
                web.new_buffers.pop_front();
            }
            if web.new_buffers.len() >= NEW_BUFFERS_PER_WINDOW {
                let host = self
                    .page_shown_url(buffer)
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "The page".to_owned());
                self.set_message(format!(
                    "{host} opened too many buffers at once: not opened"
                ));
                return;
            }
            web.new_buffers.push_back(now);
        }
        // A public page's link to the owner's network is asked about (R66).
        if !self.web_new_buffer_reach(buffer, url, show) {
            return;
        }
        self.web_link_opened(buffer, url, show);
    }

    /// Open `url`, a link of page `buffer` the owner chose to open in a buffer of its own:
    /// an `http:` or `https:` link as the page's own navigation, as Safari opens a
    /// Command-click's tab (spec/web/browser-security.md#R100); another as before.
    fn web_link_opened(&mut self, buffer: BufferId, url: &str, show: bool) {
        if let Some(parsed) = Url::parse(url)
            .ok()
            .filter(|parsed| matches!(parsed.scheme(), "http" | "https"))
        {
            self.web_open_as_page(buffer, &parsed, Some(show));
            return;
        }
        let profile = self.web_profile(buffer).to_owned();
        match self.browse_in_new_buffer(url, &profile) {
            Ok(new) if show => {
                let _ = self.switch_to_buffer(new);
            }
            Ok(_) => self.set_message(format!("Opened in a new buffer: {}", shown_url(url))),
            Err(error) => self.set_message(error.message),
        }
    }

    /// The host could not fetch the PDF `url` of page `buffer` for edom's view: said as the
    /// page's (a private page's stays out of `*Messages*`), with the URL as R12 shows it
    /// (browser-security R72). Private if the page was when the fetch started, though it is
    /// gone now (R94).
    pub fn web_pdf_download_failed(&mut self, buffer: BufferId, url: &str, why: &str) {
        let shown = shown_url(url);
        let private = self.browser.web.downloads.pdf_private.remove(&buffer)
            || (self.is_web_page(buffer) && self.web_profile(buffer) == crate::PRIVATE_PROFILE);
        self.privately_if(private, |ed| {
            ed.set_message(format!("The PDF {shown} could not be downloaded: {why}"));
        });
    }

    /// A page of `opener` opened a window on `url` (P-04): `target=_blank`, or
    /// `window.open` after a click or a key press (the host's view refuses one without).
    /// The host has made the window's view, in the opener's profile and with
    /// `window.opener` kept. It gets a new page buffer of its own, in the opener's
    /// workspace, shown in the selected window; the opener stays as it was, so a sign-in
    /// or a card check in the window can report back to it. Returns the buffer, or `None`
    /// to refuse (the opener is not a page any more).
    pub fn web_popup(&mut self, opener: BufferId, url: &str) -> Option<BufferId> {
        // Its messages are a private page's too (R186).
        self.for_page(opener, |ed| ed.web_popup_of(opener, url))
    }

    fn web_popup_of(&mut self, opener: BufferId, url: &str) -> Option<BufferId> {
        if !self.is_web_page(opener) {
            return None;
        }
        // At most NEW_BUFFERS_PER_WINDOW windows in NEW_BUFFERS_WINDOW from one page, as
        // R33 bounds Command-click: one click, or one of edom's evaluations, which give
        // the page activation, opens no flood of buffers (spec/web/browser-security.md
        // #R93). Refused windows are said once an interval. A link the owner opened in a
        // buffer of its own is counted by R33 instead (R100).
        let now = (self.monotonic)();
        let owners = Url::parse(url).ok().and_then(|parsed| {
            let web = self.browser.web.pages.get_mut(&opener)?;
            web.owner_opens
                .retain(|open| now.saturating_duration_since(open.at) <= OWNER_OPEN_WAIT);
            let at = web.owner_opens.iter().position(|open| open.url == parsed)?;
            web.owner_opens.remove(at)
        });
        if let Some(web) = self
            .browser
            .web
            .pages
            .get_mut(&opener)
            .filter(|_| owners.is_none())
        {
            while web
                .windows_opened
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) > NEW_BUFFERS_WINDOW)
            {
                web.windows_opened.pop_front();
            }
            if web.windows_opened.len() >= NEW_BUFFERS_PER_WINDOW {
                let said = web
                    .windows_refused_said
                    .is_some_and(|at| now.saturating_duration_since(at) <= NEW_BUFFERS_WINDOW);
                if !said {
                    web.windows_refused_said = Some(now);
                    let host = self
                        .page_shown_url(opener)
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .unwrap_or_else(|| "The page".to_owned());
                    self.set_message(format!(
                        "{host} opened too many windows at once: not opened"
                    ));
                }
                return None;
            }
            web.windows_opened.push_back(now);
        }
        let parsed = Url::parse(url)
            .or_else(|_| Url::parse("about:blank"))
            .ok()?;
        let workspace = self.buffer_workspace(opener).unwrap_or(self.workspace);
        // Until its view commits a document the window has no address of its own: it is
        // an `about:blank` of its opener's (R13), and the URL it was opened on is only
        // what is loading, never its address or its name (spec/web/browser-security.md
        // #R96). A page that writes into the window it opened on `bank.example` shows its
        // own drawing under its own host, not that one.
        let blank = Url::parse("about:blank").ok()?;
        let buffer = self.page_buffer_in(workspace, "about:blank", &blank).ok()?;
        let profile = self.web_profile(opener).to_owned();
        self.set_web_profile(buffer, &profile);
        self.browser.web.pages.entry(buffer).or_default().opener = Some(opener);
        let opener_host = self
            .page_shown_url(opener)
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| "page".to_owned());
        self.web_rename(buffer, &format!("about:blank of {opener_host}"));
        self.give_major_mode(buffer, crate::major_mode::WEB_MODE);
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.web = true;
            page.loading = Some(parsed.clone());
        }
        if let Some(open) = owners {
            // The owner's link: sent over `https:` first, its `http:` link opened again by
            // the owner if that fails, never loaded as edom's (R100).
            if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                web.reopen_on_fallback = open.fallback.is_some();
                web.fallback = open.fallback;
                web.fallback_by_page = false;
            }
            let said = crate::unicode::shown_name(&shown_url(url), PAGE_NAME_MAX);
            if open.show && self.switch_to_buffer(buffer).is_err() {
                return Some(buffer);
            }
            self.set_message(format!("Opened in a new buffer: {said}"));
            return Some(buffer);
        }
        let shown = self
            .page(opener)
            .and_then(|page| page.url.host_str().map(str::to_owned))
            .unwrap_or_default();
        if self.switch_to_buffer(buffer).is_err() {
            return Some(buffer);
        }
        self.set_message(format!("A window of {shown}: {}", shown_url(url)));
        Some(buffer)
    }

    /// The page that opened `buffer` as a window, if one did and is still a page.
    pub fn web_opener(&self, buffer: BufferId) -> Option<BufferId> {
        self.browser
            .web
            .pages
            .get(&buffer)?
            .opener
            .filter(|opener| self.is_web_page(*opener))
    }

    /// Report what the host's web view of `buffer` did. What a private page did is not
    /// logged in `*Messages*` (decision 0026).
    pub fn web_event(&mut self, buffer: BufferId, event: WebEvent) {
        self.for_page(buffer, |ed| ed.web_event_of(buffer, event));
    }

    fn web_event_of(&mut self, buffer: BufferId, event: WebEvent) {
        if !self.is_web_page(buffer) {
            return;
        }
        match event {
            WebEvent::State {
                phase,
                url,
                title,
                loading,
                history,
                index,
            } => {
                self.web_state(buffer, phase, url, title, loading, history, index);
                self.web_extension_page_state(buffer);
            }
            WebEvent::Failed { url, message, .. } => {
                self.web_navigation_settled(buffer);
                if self.web_fall_back(buffer, &message) {
                    return;
                }
                if let Some(page) = self.browser.pages.get_mut(&buffer) {
                    page.loading = None;
                }
                if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                    web.going_to = None;
                }
                self.set_message(match url {
                    Some(url) => format!("{} did not load: {message}", shown_url(&url)),
                    None => format!("The page did not load: {message}"),
                });
            }
            WebEvent::Message(text) => self.web_message(buffer, text),
            WebEvent::Found(found) => {
                let finds = &mut self.browser.web.finds;
                let asked = finds
                    .iter()
                    .position(|(b, _)| *b == buffer)
                    .map(|at| finds.remove(at).1);
                if !found {
                    let text = asked
                        .or_else(|| self.browser.web.last_find.clone())
                        .unwrap_or_default();
                    self.set_message(format!("Search failed: {text}"));
                }
            }
            WebEvent::Closed => {
                // Back to the page that opened the window, which is what a sign-in
                // window that closes itself expects.
                if let Some(opener) = self.web_opener(buffer) {
                    if self.main_buffer() == buffer {
                        let _ = self.switch_to_buffer(opener);
                    }
                }
                let _ = self.remove_buffer(buffer);
            }
            WebEvent::Downloaded(download) => self.web_downloaded(buffer, download),
            WebEvent::DownloadFailed { url, message } => {
                self.web_download_failed(url, &message);
            }
            WebEvent::Terminated => {
                if let Some(page) = self.browser.pages.get_mut(&buffer) {
                    page.loading = None;
                }
                self.web_leave_typing(buffer);
                self.set_message("The page's process ended; reload the page to start it again");
            }
            WebEvent::Progress(per_mille) => {
                if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                    web.progress = per_mille.min(1000);
                }
            }
            WebEvent::Security {
                only_secure,
                certificates,
            } => {
                if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                    web.security = Some((only_secure, certificates));
                }
            }
            WebEvent::UntrustedCertificate {
                host,
                fingerprint,
                subject,
            } => self.web_untrusted_certificate(buffer, &host, &fingerprint, &subject),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn web_state(
        &mut self,
        buffer: BufferId,
        phase: WebPhase,
        url: Option<String>,
        title: Option<String>,
        loading: bool,
        history: Vec<String>,
        index: usize,
    ) {
        let url = url.and_then(|url| Url::parse(&url).ok());
        let now = (self.monotonic)();
        // A window a page opened has no address of its own until its view commits a
        // document: the URL it was opened on is only what is loading (R96).
        let opened = self
            .browser
            .web
            .pages
            .get(&buffer)
            .is_some_and(|web| web.opener.is_some());
        let Some(page) = self.browser.pages.get_mut(&buffer) else {
            return;
        };
        // The view's history is the history: it holds what cannot be had from here (form
        // contents, scroll positions, entries a script pushed).
        let history: Vec<Url> = history
            .iter()
            .filter_map(|url| Url::parse(url).ok())
            .collect();
        let arrived = matches!(phase, WebPhase::Committed | WebPhase::Finished);
        if !history.is_empty() {
            let at = index.min(history.len() - 1);
            page.history = history;
            if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                web.view_at = at;
                if arrived {
                    web.going_to = None;
                }
                // On its way through its history the view still reports where it was.
                if web.going_to.is_none() {
                    page.at = at;
                }
            }
        }
        if let Some(url) = &url {
            // While the first bytes are awaited the view still reports the old page. A
            // window shows the opener's until it commits a document (spec/web/browser-
            // security.md#R96): `document.write` into it from the opener ends its
            // navigation, and what it shows then is the opener's drawing.
            let unborn = opened && page.committed.is_none();
            if unborn {
                if phase == WebPhase::Committed {
                    page.url = url.clone();
                }
            } else if phase != WebPhase::Started || !page.loaded {
                page.url = url.clone();
            }
        }
        page.loading = match (loading, &url) {
            (true, Some(url)) => Some(url.clone()),
            (true, None) => page.loading.take(),
            (false, _) => None,
        };
        let shown = page.url.clone();
        match phase {
            WebPhase::Committed => {
                // The view committed a document from this URL: the site its `page` grant
                // is checked against, whatever its script says later (browser-security R55).
                page.committed = url.clone();
                page.loaded = true;
                if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                    web.provisional = None;
                }
                // Another document: the mirror's ids are not its until a snapshot of it is
                // applied (R174).
                if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                    web.current = false;
                    web.left_doc = web.doc.clone();
                    web.script_moves = 0;
                    // The document that made it is gone (R61).
                    web.upgrade_waiting = None;
                    web.committed_at = Some(now);
                    web.title_times.clear();
                    web.title_waiting = None;
                    web.visual_asked = false;
                    web.yanks_asked = 0;
                }
                page.title = None;
                page.serial += 1;
                self.web_committed(buffer, &shown);
                // Its open question goes with the old document (R98).
                self.web_question_document_gone(buffer);
                self.history_visit(buffer);
                // A new document: the keyboard comes back, hints of the old one are gone.
                self.web_leave_typing(buffer);
                self.web_end_hints(false);
                // See spec/web/browser#R145.
                // A page chooses its URL: the buffer's name is at most 200 characters of it,
                // without a user name or password (browser-security R12).
                let name = crate::unicode::shown_name(&shown_url(shown.as_str()), PAGE_NAME_MAX);
                self.web_rename(buffer, &name);
            }
            WebPhase::Finished if is_apple_sign_in(&shown) => self.set_message(
                "Touch ID for Apple sign-in works only in Safari: & opens the page you came \
                 from there",
            ),
            WebPhase::Finished => self.set_message(format!(
                "Loaded {}",
                crate::unicode::shown_name(&shown_url(shown.as_str()), PAGE_NAME_MAX)
            )),
            WebPhase::Started | WebPhase::Changed => {}
        }
        if phase != WebPhase::Started {
            self.web_set_title(buffer, title);
        }
    }

    fn web_set_title(&mut self, buffer: BufferId, title: Option<String>) {
        // A page's title names its buffer: cut, and without what would disguise it
        // (SEC-0101).
        let title = title
            .map(|title| crate::unicode::shown_name(&title, TITLE_CHARS_MAX))
            .filter(|t| !t.is_empty());
        let same = self
            .browser
            .pages
            .get(&buffer)
            .is_none_or(|page| page.title == title);
        if title.is_none() || same {
            return;
        }
        // At most TITLES_PER_SECOND renames a second: each renames the buffer and its
        // history entry, which a page that sets its title in a loop would make the main
        // thread's work (spec/web/browser-security.md#R78). The latest waits for room.
        let now = (self.monotonic)();
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            while web
                .title_times
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) >= Duration::from_secs(1))
            {
                web.title_times.pop_front();
            }
            if web.title_times.len() >= TITLES_PER_SECOND {
                web.title_waiting = title;
                return;
            }
            web.title_times.push_back(now);
            web.title_waiting = None;
        }
        let Some(page) = self.browser.pages.get_mut(&buffer) else {
            return;
        };
        page.title.clone_from(&title);
        if let Some(title) = title {
            self.web_rename(buffer, &title);
        }
        self.history_title(buffer);
    }

    /// Apply the titles that waited for room (R78).
    fn web_titles_due(&mut self) {
        let now = (self.monotonic)();
        let due: Vec<(BufferId, String)> = self
            .browser
            .web
            .pages
            .iter()
            .filter(|(_, web)| {
                web.title_waiting.is_some()
                    && web
                        .title_times
                        .iter()
                        .filter(|at| now.saturating_duration_since(**at) < Duration::from_secs(1))
                        .count()
                        < TITLES_PER_SECOND
            })
            .filter_map(|(buffer, web)| web.title_waiting.clone().map(|t| (*buffer, t)))
            .collect();
        for (buffer, title) in due {
            self.web_set_title(buffer, Some(title));
        }
    }

    /// Name page `buffer` `name` (its title or URL), unless another buffer has that name:
    /// then `name` and the page's host, and then `<2>`, `<3>`, ... (spec/web/browser-
    /// security.md#R15), so that a page titled `*Messages*` or `init.rkt` is not found by
    /// that name.
    pub(crate) fn web_rename(&mut self, buffer: BufferId, name: &str) {
        // See spec/web/browser-security#R15.
        let taken = |ed: &Editor, candidate: &str| {
            ed.buffers()
                .into_iter()
                .any(|b| b != buffer && ed.buffer_name(b) == Some(candidate))
        };
        // A name like edom's own buffers' (`*grants*`, `*remote-control*`) is one a command
        // finds by name and writes into even before that buffer is made: never a page's
        // alone (R62).
        if !taken(self, name) && !name.starts_with('*') {
            self.rename_node(buffer, name);
            return;
        }
        let host = self
            .page_shown_url(buffer)
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| "page".to_owned());
        let base = format!("{name} {host}");
        let candidate = crate::text::unique_name(&base, |c| taken(self, c));
        self.rename_node(buffer, &candidate);
    }

    // ----- the mirror ----------------------------------------------------------------------

    /// Hand a message of the page's script to the mirror thread.
    fn web_message(&mut self, buffer: BufferId, text: String) {
        let web = &mut self.browser.web;
        let Some(page) = web.pages.get_mut(&buffer) else {
            return;
        };
        page.stats.bytes += text.len() as u64;
        if text.len() > MIRROR_MAX_MESSAGE {
            page.stats.dropped += 1;
            return;
        }
        // See spec/web/browser#R147.
        // A page whose messages pile up faster than they are built loses the newest.
        if page.waiting + text.len() > MIRROR_WAITING_MAX {
            page.stats.dropped += 1;
            page.resync_when_drained = true;
            return;
        }
        page.waiting += text.len();
        if web.worker.is_none() {
            web.worker = mirror_thread(web.inbox.clone());
        }
        let job = Job {
            buffer,
            text: Some(text),
            ids: Some(self.tree.ids()),
            waker: self.broker.waker(),
        };
        let Some(worker) = &self.browser.web.worker else {
            return;
        };
        // See spec/web/browser#R166.
        // A thread that ended (a panic while building) is replaced; what was sent to it
        // and never built counts as dropped, and each page's next patch, which the new
        // thread cannot place, asks for a snapshot.
        if let Err(std::sync::mpsc::SendError(job)) = worker.send(job) {
            self.web_mirror_restart();
            let sent = self
                .browser
                .web
                .worker
                .as_ref()
                .is_some_and(|worker| worker.send(job).is_ok());
            if !sent {
                if let Some(page) = self.web_page_mut(buffer) {
                    page.stats.dropped += 1;
                }
            }
        }
    }

    /// Start the mirror thread again after it ended, forgetting what was waiting for the
    /// old one (counted in each page's `dropped`).
    fn web_mirror_restart(&mut self) {
        let web = &mut self.browser.web;
        edom_protocol::say!("edom: the mirror thread had ended; a new one is started");
        for page in web.pages.values_mut() {
            if page.waiting > 0 {
                page.stats.dropped += 1;
                page.waiting = 0;
            }
        }
        web.worker = mirror_thread(web.inbox.clone());
    }

    /// Apply what the mirror thread has finished. Called from
    /// [`Editor::poll_background`]. Returns whether anything was applied.
    pub(crate) fn web_poll(&mut self) -> bool {
        let arrived = std::mem::take(
            &mut *self
                .browser
                .web
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let changed = !arrived.is_empty();
        // See spec/web/browser#R147.
        // Of a page's messages built since the last poll, a snapshot makes those before
        // it unneeded: only the last snapshot and what came after it are applied.
        let mut last_snapshot: HashMap<BufferId, usize> = HashMap::new();
        for (at, (buffer, _, built)) in arrived.iter().enumerate() {
            if matches!(built, Built::Snapshot { .. }) {
                last_snapshot.insert(*buffer, at);
            }
        }
        // A page sets the pace of none of edom's work (spec/web/browser-security.md#R78):
        // at most WEB_POLL_MESSAGES applied, within WEB_POLL_BUDGET, and the rest carried
        // over to the next poll, which the waker asks for at once.
        let started = Instant::now();
        let mut applied = 0usize;
        let mut arrived = arrived.into_iter().enumerate();
        while let Some((at, (buffer, bytes, built))) = arrived.next() {
            if applied >= WEB_POLL_MESSAGES || started.elapsed() >= WEB_POLL_BUDGET {
                let rest: Vec<(BufferId, usize, Built)> = std::iter::once((buffer, bytes, built))
                    .chain(arrived.by_ref().map(|(_, item)| item))
                    .collect();
                let mut inbox = self
                    .browser
                    .web
                    .inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let newer = std::mem::replace(&mut *inbox, rest);
                inbox.extend(newer);
                drop(inbox);
                if let Some(waker) = self.broker.waker() {
                    waker();
                }
                break;
            }
            if let Some(page) = self.web_page_mut(buffer) {
                page.waiting = page.waiting.saturating_sub(bytes);
            }
            if !self.is_web_page(buffer) || self.tree.buffer(buffer).is_none() {
                crate::work::drop_elsewhere(built.nodes(), built);
                continue;
            }
            let superseded = last_snapshot.get(&buffer).is_some_and(|last| at < *last)
                && matches!(built, Built::Snapshot { .. } | Built::Patch { .. });
            if superseded {
                crate::work::drop_elsewhere(built.nodes(), built);
                continue;
            }
            applied += 1;
            self.web_apply(buffer, built);
        }
        // Titles held back by TITLES_PER_SECOND, once there is room (R78).
        self.web_titles_due();
        // Navigations that waited for a document that sends no snapshot (R75).
        self.web_upgrades_expire();
        // Pages that lost messages to the bound ask for a snapshot once they drained.
        let drained: Vec<BufferId> = self
            .browser
            .web
            .pages
            .iter()
            .filter(|(_, page)| page.resync_when_drained && page.waiting < MIRROR_WAITING_MAX / 2)
            .map(|(buffer, _)| *buffer)
            .collect();
        for buffer in drained {
            if let Some(page) = self.web_page_mut(buffer) {
                page.resync_when_drained = false;
            }
            self.web_ask_resync(buffer);
        }
        changed
    }

    fn web_page_mut(&mut self, buffer: BufferId) -> Option<&mut WebPage> {
        self.browser.web.pages.get_mut(&buffer)
    }

    fn web_apply(&mut self, buffer: BufferId, built: Built) {
        let started = Instant::now();
        let mirror = matches!(built, Built::Snapshot { .. } | Built::Patch { .. });
        match built {
            Built::Snapshot {
                doc,
                truncated,
                form,
                index,
            } => {
                let nodes = form.len();
                if self.web_doc_is_old(buffer, &doc) {
                    crate::work::drop_elsewhere(nodes, form);
                    if let Some(page) = self.web_page_mut(buffer) {
                        page.stats.dropped += 1;
                    }
                    return;
                }
                if self.attach_rendered(buffer, form).is_err() {
                    return;
                }
                let seq = self.tree.change_seq();
                let Some(page) = self.web_page_mut(buffer) else {
                    return;
                };
                let fresh = page.doc.as_deref() != Some(doc.as_str());
                // A snapshot of the document shown since the last `Committed` (not a late
                // one of the document it replaced) makes the mirror current (R174).
                let mut upgrade = None;
                if page.left_doc.as_deref() != Some(doc.as_str()) {
                    page.current = true;
                    upgrade = page
                        .upgrade_waiting
                        .take()
                        .map(|(url, _)| (doc.clone(), url));
                }
                if let Some(old) = page.doc.replace(doc).filter(|_| fresh) {
                    if page.retired.len() == RETIRED_DOCS {
                        page.retired.remove(0);
                    }
                    page.retired.push(old);
                }
                let old = std::mem::replace(&mut page.index, index);
                crate::work::drop_elsewhere(old.len(), old);
                page.stats.snapshots += 1;
                page.resync_asked = None;
                page.stats.nodes = nodes;
                page.seq = seq;
                page.stats.truncated = truncated;
                if fresh {
                    let _ = self.set_point(buffer, 0);
                }
                // The page's navigation made before its mirror was current (R61).
                if let Some((doc, url)) = upgrade {
                    self.web_tell(buffer, &["replace", &doc, url.as_str()]);
                }
            }
            Built::Patch { doc, parts, text } => self.web_patch(buffer, &doc, parts, text),
            Built::Meta { doc, url, title } => {
                // A late word from a document the view has left says nothing about the
                // page shown now.
                if self.web_doc_is_old(buffer, &doc) {
                    return;
                }
                let mut moved = false;
                // A script moves its address within its origin only (`pushState`): one that
                // names another origin is a content process's lie and moves nothing (R59).
                let opener = self
                    .browser
                    .web
                    .pages
                    .get(&buffer)
                    .and_then(|web| web.opener)
                    .and_then(|opener| self.page(opener))
                    .and_then(|page| page.committed.clone());
                let url = Url::parse(&url).ok().filter(|url| {
                    script_may_say(
                        self.browser
                            .pages
                            .get(&buffer)
                            .and_then(|page| page.committed.as_ref()),
                        opener.as_ref(),
                        url,
                    )
                });
                if let (Some(page), Some(url)) = (self.browser.pages.get_mut(&buffer), url) {
                    let before = std::mem::replace(&mut page.url, url);
                    // A script moved the page (`history.pushState`) without a load: that is
                    // a visit too, unless only what history leaves out (the query, the
                    // fragment) changed.
                    let after = page.url.clone();
                    moved = page.loaded && self.history_url(&before) != self.history_url(&after);
                }
                self.web_set_title(buffer, Some(title));
                // At most SCRIPT_MOVE_VISITS visits per document by script moves: a page
                // that pushes a new path every second cannot fill the history (R177).
                let counted = moved
                    && self.web_page_mut(buffer).is_some_and(|page| {
                        let room = page.script_moves < SCRIPT_MOVE_VISITS;
                        if room {
                            page.script_moves += 1;
                        }
                        room
                    });
                if counted {
                    self.history_visit(buffer);
                }
            }
            Built::Focus {
                doc,
                editable,
                user,
                secret,
            } => {
                if !self.web_doc_is_old(buffer, &doc) {
                    if let Some(page) = self.web_page_mut(buffer) {
                        page.focus_secret = secret;
                    }
                    self.web_focus_changed(buffer, editable, user);
                }
            }
            Built::Hints { doc, hints } => {
                if !self.web_doc_is_old(buffer, &doc) {
                    self.web_hints_arrived(buffer, doc, hints);
                }
            }
            Built::Moved { doc } => {
                // Only the answer to the hint the owner chose, once: a word the page says
                // unasked starts no hints (browser-security R58).
                let asked = self.browser.web.hint_chosen.as_ref() == Some(&(buffer, doc.clone()));
                if asked && !self.web_doc_is_old(buffer, &doc) {
                    self.browser.web.hint_chosen = None;
                    self.web_hint_moved(buffer);
                }
            }
            Built::Selection { doc, found, text } => {
                // Only the answer to what the owner asked, once (R63).
                let asked = self.web_page_mut(buffer).is_some_and(|page| {
                    if found {
                        let asked = page.yanks_asked > 0;
                        page.yanks_asked = page.yanks_asked.saturating_sub(1);
                        asked
                    } else {
                        std::mem::take(&mut page.visual_asked)
                    }
                });
                if asked && !self.web_doc_is_old(buffer, &doc) {
                    self.web_selection_arrived(buffer, found, text);
                }
            }
            Built::Field {
                doc,
                id,
                kind,
                label,
                value,
            } => {
                // An answer from a document the view has left is about no field shown.
                let kind = if self.web_doc_is_old(buffer, &doc) {
                    "none"
                } else {
                    kind.as_str()
                };
                self.web_field_arrived(buffer, doc.clone(), id, kind, &label, value);
            }
            Built::Written { doc, id, ok } => self.web_field_written(buffer, &doc, id, ok),
            Built::Stats(text) => self.browser.web.report = Some(text),
            Built::Bad(reason) => {
                if let Some(page) = self.web_page_mut(buffer) {
                    page.stats.dropped += 1;
                    page.last_error = Some(reason);
                }
            }
        }
        if mirror {
            let took = started.elapsed();
            if let Some(page) = self.web_page_mut(buffer) {
                page.stats.last_apply = took;
                page.stats.max_apply = page.stats.max_apply.max(took);
                page.stats.total_apply += took;
            }
        }
    }

    /// Whether `doc` is a document the view of `buffer` showed before the one the mirror
    /// is of: a late word from it says nothing about the page shown now. A document's
    /// name starts with the time it was made; one the mirror was of before is old too, so
    /// two documents named in the same millisecond are told apart by the order their
    /// snapshots came in. Before the first snapshot nothing is old.
    fn web_doc_is_old(&self, buffer: BufferId, doc: &str) -> bool {
        fn made(doc: &str) -> u64 {
            doc.split('-')
                .next()
                .and_then(|time| time.parse().ok())
                .unwrap_or(0)
        }
        let Some(page) = self.browser.web.pages.get(&buffer) else {
            return false;
        };
        page.doc.as_deref().is_some_and(|current| {
            made(doc) < made(current) || (doc != current && page.retired.iter().any(|r| r == doc))
        })
    }

    /// Whether nothing but the page's own reports has changed the mirror of `buffer`
    /// since the last of them was applied: the mirror thread's description of it, which a
    /// patch's text was made from, is then a description of what is in the tree.
    fn web_mirror_untouched(&self, buffer: BufferId, document: NodeId) -> bool {
        let Some(page) = self.browser.web.pages.get(&buffer) else {
            return false;
        };
        let Some(mut changes) = self.tree.changes_since(page.seq) else {
            return false;
        };
        !changes.any(|change| {
            let at = match change {
                crate::tree::TreeChange::Inserted { parent, .. }
                | crate::tree::TreeChange::Removed { parent, .. } => *parent,
                crate::tree::TreeChange::Attr { node, .. }
                | crate::tree::TreeChange::Text { node } => *node,
            };
            self.tree.is_within(at, document)
        })
    }

    /// Replace the subtrees of the mirror that changed. Each part is cut out and its
    /// replacement grafted in its place; the page's new text and projection come with
    /// the patch, made on the mirror thread. What this costs grows with the patch, not
    /// with the page.
    fn web_patch(
        &mut self,
        buffer: BufferId,
        doc: &str,
        parts: Vec<Part>,
        text: Option<(Projection, ropey::Rope)>,
    ) {
        let Some(document) = self.tree.document_of(buffer) else {
            return;
        };
        let known = self
            .browser
            .web
            .pages
            .get(&buffer)
            .is_some_and(|page| page.doc.as_deref() == Some(doc));
        // The patch fits if the mirror is what the mirror thread took it to be: the same
        // document, not edited here since (an edit of mirrored nodes is allowed, and
        // overwritten), every element where it was.
        let fits = known
            && self.web_mirror_untouched(buffer, document)
            && parts.iter().all(|part| {
                self.web_node(buffer, part.target) == Some(part.old)
                    && self.tree.node(part.old).and_then(|node| node.parent()) == Some(part.parent)
            });
        // See spec/web/browser#R146.
        // A patch that would bring the mirror over its bound is dropped as one that does
        // not fit: the snapshot that heals it is bounded by itself.
        let fits = fits && {
            let added: usize = parts.iter().map(|part| part.fragment.len()).sum();
            let removed: usize = parts
                .iter()
                .map(|part| self.tree.descendants(part.old).len())
                .sum();
            let nodes = self
                .browser
                .web
                .pages
                .get(&buffer)
                .map_or(0, |p| p.stats.nodes);
            (nodes + added).saturating_sub(removed) <= MIRROR_MAX_NODES
        };
        let Some((mut projection, rope)) = text.filter(|_| fits) else {
            let nodes = parts.iter().map(|part| part.fragment.len()).sum();
            crate::work::drop_elsewhere(nodes, parts);
            if let Some(page) = self.web_page_mut(buffer) {
                page.stats.dropped += 1;
            }
            if known {
                // The mirror and the page disagree about what there is: start over.
                self.web_ask_resync(buffer);
            }
            return;
        };
        for Part {
            target: _,
            old,
            parent,
            fragment,
            index,
        } in parts
        {
            let at = self.tree.index_in_parent(old).unwrap_or(usize::MAX);
            let Ok(removed) = self.tree.remove(old) else {
                continue;
            };
            let added = fragment.len();
            let _ = self.tree.graft(parent, at, fragment);
            if let Some(page) = self.web_page_mut(buffer) {
                for node in removed.iter() {
                    let id = node
                        .element()
                        .and_then(|element| element.attr(WEB_ID_ATTR)?.parse::<u32>().ok());
                    if let Some(id) = id {
                        if page.index.get(&id) == Some(&node.id()) {
                            page.index.remove(&id);
                        }
                    }
                }
                page.index.extend(index);
                page.stats.nodes = (page.stats.nodes + added).saturating_sub(removed.len());
            }
            removed.drop_elsewhere();
        }
        // The leaf's text is the projection of the page, which came with the patch.
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.replace_rope(rope);
        }
        self.tree.note_text(buffer);
        projection.adopt(&self.tree, document);
        self.projections.set(document, projection);
        let seq = self.tree.change_seq();
        if let Some(page) = self.web_page_mut(buffer) {
            page.stats.patches += 1;
            page.seq = seq;
        }
    }

    // See spec/web/browser#R148.
    /// Ask the page for a snapshot, unless one was asked for less than
    /// [`RESYNC_AGAIN`] ago and has not come: one outstanding at a time.
    fn web_ask_resync(&mut self, buffer: BufferId) {
        let now = Instant::now();
        let Some(page) = self.web_page_mut(buffer) else {
            return;
        };
        if page
            .resync_asked
            .is_some_and(|at| now.saturating_duration_since(at) < RESYNC_AGAIN)
        {
            return;
        }
        page.resync_asked = Some(now);
        // Asked by the core, not the owner: no activation for the page (R7).
        self.web_tell(buffer, &["resync"]);
    }

    /// What the mirror of `buffer` has cost so far.
    pub fn web_mirror_stats(&self, buffer: BufferId) -> Option<MirrorStats> {
        self.browser.web.pages.get(&buffer).map(|page| page.stats)
    }

    /// Why the last message of the page's script that was dropped was not understood.
    pub fn web_last_error(&self, buffer: BufferId) -> Option<&str> {
        self.browser.web.pages.get(&buffer)?.last_error.as_deref()
    }

    /// What the page's script last reported about its own cost (`__edom.report()`).
    pub fn web_script_report(&self) -> Option<&str> {
        self.browser.web.report.as_deref()
    }

    /// The node of the mirror of `buffer` that stands for the page's element `id`.
    pub fn web_node(&self, buffer: BufferId, id: u32) -> Option<NodeId> {
        let node = *self.browser.web.pages.get(&buffer)?.index.get(&id)?;
        self.tree.node(node).map(|_| node)
    }

    /// The web page buffer `node` is in and the id the page gave the nearest element at
    /// or above it.
    pub fn web_element(&self, node: NodeId) -> Option<(BufferId, u32)> {
        let buffer = self.buffer_of_node(node)?;
        if !self.is_web_page(buffer) {
            return None;
        }
        let id = self
            .tree
            .ancestors(node)
            .find_map(|node| node.element()?.attr(WEB_ID_ATTR)?.parse().ok())?;
        Some((buffer, id))
    }

    // ----- acting on the page --------------------------------------------------------------

    /// The page, id and document of the element `node` stands for: the document as a
    /// JavaScript string, for the script to refuse an id of another document. Fails while
    /// the mirror is not current (R174): its ids may then name another document's elements.
    fn web_target(&self, node: NodeId) -> Result<(BufferId, u32, String), WireError> {
        let (buffer, id) = self
            .web_element(node)
            .ok_or_else(|| web_error(format!("Node {node} is not an element of a web page")))?;
        let doc = self
            .web_current_doc(buffer)
            .ok_or_else(|| web_error(SHOWN_ANOTHER))?;
        Ok((buffer, id, js_string(&doc)))
    }

    /// The document the mirror of `buffer` is of, when the mirror is current (R174).
    pub(crate) fn web_current_doc(&self, buffer: BufferId) -> Option<String> {
        let page = self.browser.web.pages.get(&buffer)?;
        page.current.then(|| page.doc.clone()).flatten()
    }

    /// Click the element of a web page that mirror node `node` stands for (or is text
    /// of): a link is followed, a button pressed, a text field focused. The page does
    /// what it does for a click; a navigation that follows comes back through
    /// [`Editor::web_navigation`].
    pub fn web_click(&mut self, node: NodeId) -> Result<(), WireError> {
        let (buffer, id, doc) = self.web_target(node)?;
        self.web_eval(
            buffer,
            format!("window.__edom && __edom.activate({doc}, {id})"),
        );
        Ok(())
    }

    /// Give the page's focus to the element `node` stands for and scroll it into view.
    pub fn web_focus_node(&mut self, node: NodeId) -> Result<(), WireError> {
        let (buffer, id, doc) = self.web_target(node)?;
        self.web_eval(
            buffer,
            format!("window.__edom && __edom.focus({doc}, {id})"),
        );
        Ok(())
    }

    /// Set the value of the form field `node` stands for, as typing it would.
    pub fn web_set_value(&mut self, node: NodeId, value: &str) -> Result<(), WireError> {
        let (buffer, id, doc) = self.web_target(node)?;
        self.web_eval(
            buffer,
            format!(
                "window.__edom && __edom.setValue({doc}, {id}, {})",
                js_string(value)
            ),
        );
        Ok(())
    }

    /// `set-attr` on a mirrored element of a live web page, from a batch of operations
    /// (the protocol's way for Lisp to act on a page; WV-0012). Two attributes are
    /// requests to the page and change nothing in the tree: `value` sets a form field's
    /// value, and [`WEB_DO_ATTR`] with `click` or `focus` clicks or focuses the element.
    /// Returns whether the attribute was such a request.
    pub(crate) fn web_set_attr(
        &mut self,
        node: NodeId,
        name: &str,
        value: Option<&str>,
    ) -> Result<bool, WireError> {
        if self.tree.element(node).is_none() || self.web_element(node).is_none() {
            return Ok(false);
        }
        match (name, value) {
            ("value", value) => self.web_set_value(node, value.unwrap_or(""))?,
            (WEB_DO_ATTR, Some("click")) => self.web_click(node)?,
            (WEB_DO_ATTR, Some("focus")) => self.web_focus_node(node)?,
            (WEB_DO_ATTR, other) => {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{WEB_DO_ATTR} is click or focus, not {other:?}"),
                ));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// `remove-node` on a mirrored element of a live web page: the page removes its
    /// element. Returns whether `node` was one.
    pub(crate) fn web_remove(&mut self, node: NodeId) -> bool {
        if self.tree.element(node).is_none() {
            return false;
        }
        let Some((buffer, id)) = self.web_element(node) else {
            return false;
        };
        // Nothing is sent while the mirror's ids may be another document's (R174).
        if let Some(doc) = self.web_current_doc(buffer) {
            let doc = js_string(&doc);
            self.web_eval(
                buffer,
                format!("window.__edom && __edom.remove({doc}, {id})"),
            );
        }
        true
    }

    /// Scroll the web page of `buffer` by `lines` screen lines, if it is one. Returns
    /// whether it was.
    pub(crate) fn web_scroll_lines(&mut self, buffer: BufferId, lines: i64) -> bool {
        if !self.is_web_page(buffer) {
            return false;
        }
        let rows = self.selected_window_lines().max(1);
        self.web_eval(
            buffer,
            format!("window.__edom && __edom.scrollLines({lines}, {rows})"),
        );
        true
    }

    /// The host reports key releases ([`Editor::key_released`]). The keys that scroll a
    /// web page line by line then scroll for as long as they are held, at the view's own
    /// pace, instead of by a step for every repeat of the key.
    pub fn set_key_releases(&mut self, on: bool) {
        self.browser.web.releases = on;
        if !on {
            self.keys_released();
        }
    }

    /// The key of `chord` came up.
    pub fn key_released(&mut self, chord: KeyChord) {
        if self
            .browser
            .web
            .scroll_key
            .is_some_and(|(_, held, _)| held.key == chord.key)
        {
            self.keys_released();
        }
    }

    /// Whatever key was down is not any more (the window lost the keyboard, say).
    pub fn keys_released(&mut self) {
        if let Some((buffer, _, down)) = self.browser.web.scroll_key.take() {
            if self.is_web_page(buffer) {
                self.web_command(WebCommand::KeyScroll {
                    buffer,
                    down,
                    pressed: false,
                    repeat: false,
                });
            }
        }
    }

    /// A key went down: a key that was scrolling a page stops, unless this is that key
    /// repeating.
    pub(crate) fn web_key_pressed(&mut self, chord: KeyChord) {
        if self
            .browser
            .web
            .scroll_key
            .is_some_and(|(_, held, _)| held != chord)
        {
            self.keys_released();
        }
    }

    /// `j` or `k` on a web page. With a host that reports releases and no count the page
    /// scrolls while the key is held; otherwise by `lines` lines.
    fn web_scroll_key(&mut self, inv: &Invocation, down: bool) {
        // The arrow keys this scrolls with would move the caret of a field the page kept
        // the focus in: the field lets it go first.
        self.web_release_focus(inv.buffer);
        let lines = if down { 3 } else { -3 } * count(inv);
        let held = match inv.last_key {
            Some(chord) if self.browser.web.releases && inv.prefix_arg.is_none() => chord,
            _ => {
                self.web_scroll_lines(inv.buffer, lines);
                return;
            }
        };
        let repeat = self.browser.web.scroll_key == Some((inv.buffer, held, down));
        self.browser.web.scroll_key = Some((inv.buffer, held, down));
        self.web_command(WebCommand::KeyScroll {
            buffer: inv.buffer,
            down,
            pressed: true,
            repeat,
        });
    }

    /// Scroll the web page of `buffer` by `screens` screenfuls (negative is up).
    fn web_scroll_screens(&mut self, buffer: BufferId, screens: f64) {
        self.web_eval(
            buffer,
            format!("window.__edom && __edom.scrollScreens({screens})"),
        );
    }

    /// The size the web page of `buffer` is shown at, in percent.
    pub fn web_zoom(&self, buffer: BufferId) -> Option<u32> {
        let page = self.browser.web.pages.get(&buffer)?;
        // A page that was never zoomed has no size recorded.
        Some(if page.zoom == 0 { 100 } else { page.zoom })
    }

    /// Show the web page of `buffer` at `percent` of its natural size, within
    /// [`WEB_ZOOM_MIN`] and [`WEB_ZOOM_MAX`].
    fn web_set_zoom(&mut self, buffer: BufferId, percent: u32) {
        let percent = percent.clamp(WEB_ZOOM_MIN, WEB_ZOOM_MAX);
        if let Some(page) = self.web_page_mut(buffer) {
            page.zoom = percent;
        }
        self.web_command(WebCommand::Zoom { buffer, percent });
        self.set_message(format!("Zoom {percent}%"));
    }

    // ----- the reader -----------------------------------------------------------------------

    /// The article of the web page of `buffer`, as HTML: the mirror's `article` element,
    /// else its `main`, else its body, without navigation, forms and the page's own
    /// header, footer and sidebars. Links are kept, made absolute. `None` when the page
    /// has not been mirrored yet or holds no text.
    pub fn web_reader_html(&self, buffer: BufferId) -> Option<String> {
        let page = self.page(buffer)?;
        let base = Url::parse(page.url()).ok()?;
        let title = page.title().unwrap_or(page.url()).to_owned();
        let document = self.buffer_document(buffer)?;
        let top = self.tree.rendered_form(document)?;
        let find = |wanted: &dyn Fn(&crate::tree::ElementData) -> bool| {
            let mut stack = vec![top];
            while let Some(id) = stack.pop() {
                let node = self.tree.node(id)?;
                if node.element().is_some_and(wanted) {
                    return Some(id);
                }
                stack.extend(node.children().iter().rev());
            }
            None
        };
        let root = find(&|e| e.local_name() == "article")
            .or_else(|| find(&|e| e.local_name() == "main" || e.attr("role") == Some("main")))
            .unwrap_or(top);
        let mut body = String::new();
        self.web_reader_write(root, root, &base, &mut body);
        if body
            .chars()
            .all(|c| c.is_whitespace() || c == '<' || c == '>')
        {
            return None;
        }
        let mut html = String::with_capacity(body.len() + 512);
        html.push_str("<!doctype html><html><head><meta charset=\"utf-8\"><title>");
        escape_html(&format!("Reader: {title}"), &mut html);
        html.push_str("</title></head><body><article style=\"");
        html.push_str(READER_STYLE);
        html.push_str("\"><h1>");
        escape_html(&title, &mut html);
        html.push_str("</h1>");
        html.push_str(&body);
        html.push_str("</article></body></html>");
        Some(html)
    }

    /// Write the reader's HTML of the subtree at `id` (below the article `root`) to `out`.
    /// The walk keeps its own stack: a mirror nests as deep as its patches make it, and
    /// this runs on the editor's thread (spec/core/tree#R55, spec/web/browser#R183).
    // See spec/web/browser#R183.
    fn web_reader_write(&self, id: NodeId, root: NodeId, base: &Url, out: &mut String) {
        enum Step<'a> {
            Node(NodeId),
            Close(&'a str),
        }
        let mut stack = vec![Step::Node(id)];
        while let Some(step) = stack.pop() {
            let id = match step {
                Step::Node(id) => id,
                Step::Close(name) => {
                    out.push_str("</");
                    out.push_str(name);
                    out.push('>');
                    continue;
                }
            };
            let Some(node) = self.tree.node(id) else {
                continue;
            };
            if let Some(text) = node.as_text() {
                escape_html(&text.text(), out);
                continue;
            }
            let Some(element) = node.element() else {
                continue;
            };
            let name = element.local_name();
            let skipped =
                matches!(
                    name,
                    "nav"
                        | "footer"
                        | "aside"
                        | "form"
                        | "button"
                        | "input"
                        | "select"
                        | "textarea"
                        | "label"
                        | "dialog"
                        | "menu"
                ) || matches!(
                    element.attr("role"),
                    Some("navigation" | "banner" | "contentinfo" | "complementary" | "search")
                ) || (name == "header" && id != root && !self.web_inside_article(id, root));
            if skipped && id != root {
                continue;
            }
            // Only elements that mean something to a reader are written as themselves; any
            // other is its children.
            let kept = matches!(
                name,
                "h1" | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "p"
                    | "ul"
                    | "ol"
                    | "li"
                    | "blockquote"
                    | "pre"
                    | "code"
                    | "em"
                    | "strong"
                    | "b"
                    | "i"
                    | "a"
                    | "table"
                    | "thead"
                    | "tbody"
                    | "tr"
                    | "td"
                    | "th"
                    | "dl"
                    | "dt"
                    | "dd"
                    | "figure"
                    | "figcaption"
                    | "section"
                    | "div"
                    | "hr"
                    | "br"
                    | "sup"
                    | "sub"
            );
            if kept {
                out.push('<');
                out.push_str(name);
                if name == "a" {
                    // Only a web address is a link in the reader: a `file:`, `data:` or
                    // `javascript:` one is its text (spec/web/browser#R185).
                    // See spec/web/browser#R185.
                    if let Some(target) = element
                        .attr("href")
                        .and_then(|href| base.join(href).ok())
                        .filter(|url| matches!(url.scheme(), "http" | "https"))
                    {
                        out.push_str(" href=\"");
                        escape_html(target.as_str(), out);
                        out.push('"');
                    }
                }
                out.push('>');
                if !matches!(name, "hr" | "br") {
                    stack.push(Step::Close(name));
                }
            }
            stack.extend(node.children().iter().rev().map(|child| Step::Node(*child)));
        }
    }

    /// Whether `id` is inside an `article` element below `root`.
    fn web_inside_article(&self, id: NodeId, root: NodeId) -> bool {
        self.tree
            .ancestors(id)
            .take_while(|node| node.id() != root)
            .any(|node| node.element().is_some_and(|e| e.local_name() == "article"))
    }

    /// Open the article of the web page of `buffer` in a buffer of its own, drawn by the
    /// editor: text in the tree, where every motion, search and yank works.
    fn web_open_reader(&mut self, buffer: BufferId) -> Result<BufferId, WireError> {
        let Some(html) = self.web_reader_html(buffer) else {
            return Err(web_error("The page has no text to read yet"));
        };
        let url = self
            .page(buffer)
            .and_then(|page| Url::parse(page.url()).ok())
            .ok_or_else(|| web_error("This buffer does not show a page"))?;
        // The reader is the page's: of its profile before anything is recorded of it (no
        // history or session entry for a private page), and read as the page is (R44).
        let profile = self.web_profile(buffer).to_owned();
        let reader = self.new_page_buffer(&url)?;
        self.set_web_profile(reader, &profile);
        self.browser.web.readers.insert(reader);
        self.show_page(
            Some(reader),
            crate::net::Response {
                url,
                content_type: Some("text/html; charset=utf-8".to_owned()),
                body: html.into_bytes(),
            },
        )
    }

    // ----- selecting text ------------------------------------------------------------------

    /// Visual state on the web page of `buffer`: the page starts a selection at the one
    /// it has, or at the first text in view.
    fn web_start_visual(&mut self, buffer: BufferId, linewise: bool) {
        if self.evil_enabled() && self.current_buffer() == buffer {
            self.evil_cancel_pending();
            self.evil_set_state(EvilState::Visual { linewise });
        }
        if let Some(page) = self.web_page_mut(buffer) {
            page.visual_asked = true;
        }
        self.web_eval(
            buffer,
            format!("window.__edom && __edom.visual({linewise})"),
        );
    }

    /// Leave visual state on the web page of `buffer`, if it is the current buffer.
    fn web_leave_visual(&mut self, buffer: BufferId) {
        if self.current_buffer() == buffer
            && matches!(self.evil_state(), Some(EvilState::Visual { .. }))
        {
            self.evil_set_state(EvilState::Normal);
        }
    }

    fn web_selection_arrived(&mut self, buffer: BufferId, found: bool, text: String) {
        if !found {
            // The page has no cursor in view to start a selection at: ask where, with
            // marks, and select from the one chosen.
            self.web_leave_visual(buffer);
            if self.current_buffer() == buffer && self.minibuffer().is_none() {
                let select = Some(text == "line");
                let _ = self.web_start_hints(buffer, HintsFor::Marks { select });
            }
            return;
        }
        if text.is_empty() {
            self.set_message("Nothing is selected");
            return;
        }
        let chars = text.chars().count();
        self.kill_ring.push(text);
        self.set_message(format!(
            "Copied {chars} character{}",
            if chars == 1 { "" } else { "s" }
        ));
    }

    // ----- who has the keyboard ------------------------------------------------------------

    /// The web page that has the keyboard, if one has: the current buffer, when it shows
    /// a web page, no prompt is open, and evil is in insert state (or, with evil off, a
    /// text field of the page has the focus or `web-insert` was run).
    pub fn web_keys_owner(&self) -> Option<BufferId> {
        let buffer = self.current_buffer();
        self.web_has_keys(buffer).then_some(buffer)
    }

    // See spec/web/browser-security.md#R46.
    /// Whether the page that has the keyboard ([`Editor::web_keys_owner`]) has a secret's
    /// field focused (`type=password`, once a password, masked with
    /// `-webkit-text-security`, or an `autocomplete` that names a secret): the front end
    /// turns secure event input on for it, as for a secret prompt.
    pub fn web_secret_field_has_keys(&self) -> bool {
        self.web_keys_owner()
            .and_then(|buffer| self.browser.web.pages.get(&buffer))
            .is_some_and(|page| page.focus_secret)
    }

    pub(crate) fn web_has_keys(&self, buffer: BufferId) -> bool {
        let Some(page) = self.browser.web.pages.get(&buffer) else {
            return false;
        };
        if self.current_buffer() != buffer
            || self.minibuffer().is_some()
            || self.web_extension_popup_has_keys()
        {
            return false;
        }
        match self.evil_state() {
            Some(state) => state == EvilState::Insert,
            None => page.typing,
        }
    }

    /// The first chords of the keys edom keeps while a page has the keyboard: those
    /// bound in [`WEB_INSERT_LAYER`].
    pub fn web_kept_keys(&self) -> Vec<KeyChord> {
        let mut kept: Vec<KeyChord> = self
            .layer_bindings(self.web_kept_layer(self.current_buffer()))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(keys, _)| keys.chords().first().copied())
            .collect();
        kept.dedup();
        kept
    }

    /// Whether the page of `buffer` has every key but the one that takes them back.
    pub fn web_passthrough(&self, buffer: BufferId) -> bool {
        self.browser
            .web
            .pages
            .get(&buffer)
            .is_some_and(|page| page.passthrough)
    }

    /// The layer whose keys edom keeps while the page of `buffer` has the keyboard.
    fn web_kept_layer(&self, buffer: BufferId) -> &'static str {
        if self.web_passthrough(buffer) {
            WEB_PASSTHROUGH_LAYER
        } else {
            WEB_INSERT_LAYER
        }
    }

    /// Whether a key press of `chord` belongs to the page now, not to the keymap. A host
    /// with a keyboard asks this for every key before it gives it to the editor.
    ///
    /// A key the input method composes with (one that starts a sequence, or any key while
    /// one is pending on the page) is the editor's: the method sends the page what the
    /// keys resolve to ([`Editor::web_type_text`]).
    pub fn web_key_goes_to_page(&self, chord: KeyChord) -> Option<BufferId> {
        let owner = self.web_keys_owner()?;
        let pending = !self.pending_keys().is_empty();
        (!pending
            && !self.web_kept_keys().contains(&chord)
            && !self.input_method_wants_key(owner, chord))
        .then_some(owner)
    }

    /// Type `text` into the field of the page of `buffer` that has the focus, as the
    /// keyboard would (`insertText`, so the page sees input events).
    pub(crate) fn web_type_text(&mut self, buffer: BufferId, text: &str) {
        self.web_eval(
            buffer,
            format!("window.__edom && __edom.type({})", js_string(text)),
        );
    }

    /// Keymap lookup while the page of `buffer` has the keyboard.
    pub(crate) fn web_lookup(&self, buffer: BufferId, keys: &[KeyChord]) -> Lookup<'_> {
        let kept = self.web_kept_layer(buffer);
        let found = self
            .keymaps
            .lookup_ranked(buffer, keys, |layer, _| (layer == kept).then_some(0));
        match found {
            Lookup::Unbound if keys.len() == 1 => Lookup::Command {
                command: &self.browser.web.pass_key,
                layer: kept,
                remapped_from: None,
            },
            found => found,
        }
    }

    /// What `describe-key` lists for `keys` while the page of `buffer` has the keyboard.
    pub(crate) fn web_key_bindings(&self, buffer: BufferId, keys: &[KeyChord]) -> Vec<KeyBinding> {
        let target = match self.web_lookup(buffer, keys) {
            Lookup::Command { command, .. } => BindingTarget::Command(command.to_string()),
            Lookup::Prefix => BindingTarget::Prefix,
            Lookup::Unbound => return Vec::new(),
        };
        vec![KeyBinding {
            layer: self.web_kept_layer(buffer).to_owned(),
            precedence: WEB_PRECEDENCE,
            target,
        }]
    }

    /// The page whose web view keeps the system's keyboard focus while the editor gets
    /// the keys (WV-0062): the current buffer's, after ESC took the keyboard back from it
    /// and before anything took the page's focus away.
    pub fn web_focus_kept(&self) -> Option<BufferId> {
        let buffer = self.current_buffer();
        let page = self.browser.web.pages.get(&buffer)?;
        (page.focus_kept
            && !self.web_has_keys(buffer)
            && self.minibuffer().is_none()
            && !self.web_extension_popup_has_keys())
        .then_some(buffer)
    }

    /// Take the page's focus out of the field it kept it in after ESC, if it did.
    fn web_release_focus(&mut self, buffer: BufferId) {
        let kept = self
            .web_page_mut(buffer)
            .map(|page| std::mem::take(&mut page.focus_kept))
            .unwrap_or(false);
        if kept {
            self.web_eval(buffer, "window.__edom && __edom.blur()".to_owned());
        }
    }

    /// Give the keyboard to the page of `buffer`.
    fn web_enter_typing(&mut self, buffer: BufferId, auto: bool) {
        if let Some(page) = self.web_page_mut(buffer) {
            page.typing = true;
            page.auto = auto;
            page.focus_kept = false;
        }
        if self.evil_enabled() && self.current_buffer() == buffer && self.minibuffer().is_none() {
            self.evil_cancel_pending();
            self.evil_set_state(EvilState::Insert);
        }
    }

    /// Take the keyboard back from the page of `buffer`.
    fn web_leave_typing(&mut self, buffer: BufferId) {
        let had = self.web_has_keys(buffer);
        if let Some(page) = self.web_page_mut(buffer) {
            page.typing = false;
            page.auto = false;
            page.passthrough = false;
        }
        // The state is the buffer's: a page that is not current (another buffer is, or a
        // prompt is open) is not left in insert state for the return either.
        if (had || self.current_buffer() != buffer)
            && self.evil_state_of(buffer) == Some(EvilState::Insert)
        {
            self.evil_set_state_of(buffer, EvilState::Normal);
        }
    }

    /// The page says whether one of its text fields has the focus. `user` says the focus
    /// came from a click or from the editor, not from the page's own script: a page that
    /// focuses its search box when it loads does not get the keyboard for that. For no
    /// field, `user` says the owner left it (a click elsewhere, ESC, another buffer): a
    /// page that blurs its own field keeps the keyboard, so that the owner's next letters
    /// do not run commands he did not mean, `p` a paste into the page among them
    /// (spec/web/browser-security.md#R76).
    fn web_focus_changed(&mut self, buffer: BufferId, editable: bool, user: bool) {
        let Some(page) = self.browser.web.pages.get(&buffer) else {
            return;
        };
        let (typing, auto) = (self.web_has_keys(buffer), page.auto);
        if editable && user && !typing {
            // A click gave the page the keys edom's own keys had: said, since no test of
            // what the owner can see is complete (spec/web/browser-security.md#R77).
            let normal = self.evil_enabled()
                && self.current_buffer() == buffer
                && self.evil_state() == Some(EvilState::Normal);
            self.web_enter_typing(buffer, true);
            if normal {
                let host = self
                    .page_shown_url(buffer)
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "the page".to_owned());
                self.for_page(buffer, |ed| {
                    ed.set_message(format!("Typing into {host}'s field"))
                });
            }
        } else if !editable && user && typing && auto {
            self.web_leave_typing(buffer);
        }
    }

    // ----- hints ---------------------------------------------------------------------------

    /// The hints shown on the page of the current buffer, once the page has answered.
    pub fn web_hints(&self) -> Option<&[WebHint]> {
        self.browser.web.hinting.as_ref()?.hints.as_deref()
    }

    /// Whether hints are being shown or asked for.
    pub fn web_hinting(&self) -> bool {
        self.browser.web.hinting.is_some()
    }

    /// The element of the hint the owner chose had moved, so nothing was activated: say
    /// so and draw the labels again, through the script's channel since no key of the
    /// owner's asks for them now (spec/web/browser-security.md#R7, #R8).
    fn web_hint_moved(&mut self, buffer: BufferId) {
        if !self.is_web_page(buffer) {
            return;
        }
        // Hints take every buffer's keys: not for a page the owner has left (R58).
        if self.current_buffer() != buffer {
            self.set_message("The page moved what that hint was on");
            return;
        }
        let mark = self.web_commands_mark();
        if self.web_start_hints(buffer, HintsFor::Clicking).is_ok() {
            // The labels are asked for as told, not run as the owner's script.
            let started: Vec<WebCommand> = self.browser.web.commands.drain(mark..).collect();
            for command in started {
                match command {
                    WebCommand::Eval { buffer: b, .. } if b == buffer => {}
                    other => self.browser.web.commands.push(other),
                }
            }
            self.web_tell(buffer, &["hints"]);
        }
        self.set_message("The page moved what that hint was on");
    }

    fn web_start_hints(&mut self, buffer: BufferId, what: HintsFor) -> Result<(), WireError> {
        if !self.is_web_page(buffer) {
            return Err(web_error("Hints are for web pages"));
        }
        self.web_end_hints(true);
        self.browser.web.hinting = Some(Hinting {
            buffer,
            what,
            typed: String::new(),
            hints: None,
            doc: String::new(),
        });
        let _ = self.keymaps.set_everywhere(WEB_HINT_LAYER, true);
        self.web_eval(
            buffer,
            match what {
                HintsFor::Clicking => "window.__edom && __edom.hints()",
                HintsFor::NewBuffer => "window.__edom && __edom.hints(true)",
                HintsFor::Marks { .. } => "window.__edom && __edom.marks()",
            }
            .to_owned(),
        );
        Ok(())
    }

    /// Stop showing hints. `clear` removes the labels from the page (not needed when the
    /// page itself is gone).
    fn web_end_hints(&mut self, clear: bool) {
        let Some(hinting) = self.browser.web.hinting.take() else {
            return;
        };
        let _ = self.keymaps.set_everywhere(WEB_HINT_LAYER, false);
        if clear && self.is_web_page(hinting.buffer) {
            self.web_tell(hinting.buffer, &["clearHints"]);
        }
    }

    fn web_hints_arrived(&mut self, buffer: BufferId, doc: String, hints: Vec<WebHint>) {
        let Some(hinting) = self.browser.web.hinting.as_mut() else {
            // Nobody waits for them any more.
            self.web_tell(buffer, &["clearHints"]);
            return;
        };
        if hinting.buffer != buffer {
            return;
        }
        if hints.is_empty() {
            let what = hinting.what;
            self.web_end_hints(true);
            self.set_message(match what {
                HintsFor::Clicking => "Nothing to follow in view",
                HintsFor::NewBuffer => "No link in view",
                HintsFor::Marks { .. } => "No text in view",
            });
            return;
        }
        hinting.hints = Some(hints);
        hinting.doc = doc;
        self.web_hint_progress();
    }

    /// Look at what has been typed against the labels: follow the one it names, give up
    /// if it can name none, and otherwise show which are left.
    fn web_hint_progress(&mut self) {
        let Some(hinting) = self.browser.web.hinting.as_ref() else {
            return;
        };
        let buffer = hinting.buffer;
        let what = hinting.what;
        let typed = hinting.typed.clone();
        let hinting_doc = hinting.doc.clone();
        let doc = js_string(&hinting_doc);
        // What the page says of an element is shown cut and without format characters
        // (spec/web/browser.md#R190, R145): a content process may send any text.
        // A link's address without a user name or password (browser-security R12).
        let shown = |text: &str| crate::unicode::shown_name(&shown_url(text), PAGE_NAME_MAX);
        let Some(hints) = hinting.hints.as_ref() else {
            return;
        };
        let chosen = hints.iter().find(|hint| hint.label == typed).cloned();
        let possible = hints
            .iter()
            .filter(|hint| hint.label.starts_with(&typed))
            .count();
        if let (Some(hint), HintsFor::Marks { select }) = (&chosen, what) {
            // The page takes its labels away itself, with the mark.
            self.web_end_hints(false);
            let mode = match select {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            };
            if select.is_some() {
                if let Some(page) = self.web_page_mut(buffer) {
                    page.visual_asked = true;
                }
            }
            self.web_eval(
                buffer,
                format!(
                    "window.__edom && __edom.markChosen({doc}, {}, {mode})",
                    hint.id
                ),
            );
            if let Some(linewise) = select {
                if self.evil_enabled() && self.current_buffer() == buffer {
                    self.evil_cancel_pending();
                    self.evil_set_state(EvilState::Visual { linewise });
                }
            }
            self.set_message(format!("Cursor at: {}", shown(&hint.text)));
        } else if let (Some(hint), HintsFor::NewBuffer) = (&chosen, what) {
            self.web_end_hints(true);
            // A public page's link to the owner's network is asked about (R66).
            if !self.web_new_buffer_reach(buffer, &hint.text, false) {
                return;
            }
            self.web_link_opened(buffer, &hint.text, false);
        } else if let Some(hint) = chosen {
            self.web_end_hints(true);
            // The page may answer that the element moved, once (R58).
            self.browser.web.hint_chosen = Some((buffer, hinting_doc));
            // The script activates it only if it is still where it was labelled
            // (spec/web/browser-security.md#R8).
            self.web_eval(
                buffer,
                format!("window.__edom && __edom.activateHint({doc}, {})", hint.id),
            );
            self.set_message(match hint.kind.as_str() {
                "link" => format!("Following {}", shown(&hint.text)),
                "field" => format!("In the field {}", shown(&hint.text)),
                _ => format!("Pressed {}", shown(&hint.text)),
            });
        } else if possible == 0 {
            self.web_end_hints(true);
            self.set_message(format!("No hint {typed}"));
        } else {
            if !typed.is_empty() {
                self.web_eval(
                    buffer,
                    format!("window.__edom && __edom.hintTyped({})", js_string(&typed)),
                );
            }
            self.set_message(format!("Hint: {typed}"));
        }
    }

    // ----- links through the mirror --------------------------------------------------------

    /// After `next-link` or `previous-link` focused mirror node `link` of a web page:
    /// show it in the page too.
    pub(crate) fn web_show_focus(&mut self, link: NodeId) {
        if self.web_element(link).is_some() {
            let _ = self.web_focus_node(link);
        }
    }
}

/// `url` as the owner is shown it in a buffer name, a message or a prompt: its host in
/// ASCII (`xn--`, as the URL parser keeps it), and no user name or password
/// (spec/web/browser-security.md#R10, #R12). A string that does not parse is cleaned as a
/// title is.
pub fn shown_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut parsed) => {
            if parsed.has_authority() {
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
            }
            crate::unicode::shown_name(parsed.as_str(), SHOWN_URL_CHARS)
        }
        Err(_) => crate::unicode::shown_name(url, SHOWN_URL_CHARS),
    }
}

/// The setting that gives private pages Lockdown Mode (spec/web/browser-security.md Q10).
pub const WEB_PRIVATE_LOCKDOWN: &str = "web-private-lockdown";

/// The setting that lets a page fill the screen (spec/web/browser-security.md#R102).
pub const WEB_FULLSCREEN: &str = "web-fullscreen";

/// The setting that names the browser `web-browse-with-external-browser` opens pages in,
/// by its bundle identifier (spec/web/browser-security.md#R103).
pub const WEB_EXTERNAL_BROWSER: &str = "web-external-browser";
const DEFAULT_EXTERNAL_BROWSER: &str = "com.apple.Safari";

/// `web-external-browser` is a bundle identifier: letters, digits, `-` and `.`.
fn check_external_browser(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    let id = ed.web_external_browser();
    let fits = (1..=255).contains(&id.len()) && id.contains('.');
    if fits
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
    {
        return Ok(());
    }
    Err(web_error(format!(
        "{} is not an application's bundle identifier, such as com.apple.Safari",
        crate::unicode::shown_name(&id, 80)
    )))
}

/// Whether `url` is Apple's page that asks who signs in with Apple. macOS shows its own
/// Touch ID sheet instead of this page only to a browser with an entitlement Apple gives
/// (WV-0076), so in edom the page asks for the password.
fn is_apple_sign_in(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("appleid.apple.com")
        && url.path().starts_with("/auth/authorize")
}

impl Editor {
    /// Whether the views' pages may fill the screen ([`WEB_FULLSCREEN`], on unless the
    /// owner turns it off).
    pub fn web_fullscreen(&self) -> bool {
        !matches!(self.setting_value(WEB_FULLSCREEN), Some(Value::Bool(false)))
    }

    fn web_external_browser(&self) -> String {
        match self.setting_value(WEB_EXTERNAL_BROWSER) {
            Some(Value::Str(id)) => id.trim().to_owned(),
            _ => DEFAULT_EXTERNAL_BROWSER.to_owned(),
        }
    }

    /// The URL `web-browse-with-external-browser` opens for `buffer`: its page's, or on
    /// Apple's sign-in the page that sent it there, since a sign-in is finished in the
    /// browser that began it (spec/web/browser-security.md#R103).
    fn web_external_url(&self, buffer: BufferId) -> Option<Url> {
        let shown = self.page_shown_url(buffer)?;
        if !is_apple_sign_in(&shown) {
            return Some(shown);
        }
        let page = self.page(buffer)?;
        let before = page.history.get(..page.at).unwrap_or_default();
        let opener = self.browser.web.pages.get(&buffer).and_then(|w| w.opener);
        before
            .iter()
            .rev()
            .find(|url| matches!(url.scheme(), "http" | "https") && !is_apple_sign_in(url))
            .cloned()
            .or_else(|| self.page_shown_url(opener?))
            .or(Some(shown))
    }

    /// Say which WebKit the host's views run (its bundle version), for `web-page-info`
    /// (spec/web/browser-security.md#R39): the system's, updated with macOS and Safari.
    pub fn set_web_engine_version(&mut self, version: Option<String>) {
        self.browser.web.engine_version = version
            .map(|v| crate::unicode::shown_name(&v, 40))
            .filter(|v| !v.is_empty());
    }

    /// Whether the views of private pages are made with Lockdown Mode
    /// ([`WEB_PRIVATE_LOCKDOWN`], on unless the owner turns it off).
    pub fn web_private_lockdown(&self) -> bool {
        !matches!(
            self.setting_value(WEB_PRIVATE_LOCKDOWN),
            Some(Value::Bool(false))
        )
    }
}

/// The most messages of pages one poll applies, and the time it may spend on them; the rest
/// wait for the next poll (spec/web/browser-security.md#R78).
const WEB_POLL_MESSAGES: usize = 256;
const WEB_POLL_BUDGET: Duration = Duration::from_millis(4);

/// The most times a second a document's title renames its buffer and its history entry;
/// a later title waits for room (R78).
const TITLES_PER_SECOND: usize = 4;

/// How long a page's upgraded navigation waits for a snapshot of its document, and how
/// long after a commit a document that has sent none is taken to send none (WebKit's PDF,
/// image and text documents; spec/web/browser-security.md#R75).
const UPGRADE_WAIT: Duration = Duration::from_secs(3);

/// The most buffers a page opens by Command-click in [`NEW_BUFFERS_WINDOW`]
/// (spec/web/browser-security.md#R33).
const NEW_BUFFERS_PER_WINDOW: usize = 5;
const NEW_BUFFERS_WINDOW: Duration = Duration::from_secs(10);

/// The most characters of a URL a message or a name shows.
const SHOWN_URL_CHARS: usize = 2000;

/// Whether `url` carries a user name or a password.
pub(crate) fn url_has_userinfo(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| !u.username().is_empty() || u.password().is_some())
}

// ----- commands ----------------------------------------------------------------------------

fn count(inv: &Invocation) -> i64 {
    inv.prefix_arg.unwrap_or(1)
}

fn require_web(ed: &Editor, buffer: BufferId) -> Result<(), WireError> {
    if ed.is_web_page(buffer) {
        Ok(())
    } else {
        Err(web_error("This buffer does not show a web page"))
    }
}

fn find(ed: &mut Editor, inv: &Invocation, backwards: bool) -> Result<(), WireError> {
    require_web(ed, inv.buffer)?;
    match inv.args.first() {
        Some(Value::Str(text)) if !text.is_empty() => {
            ed.browser.web.last_find = Some(text.clone());
            send_find(ed, inv.buffer, text.clone(), backwards);
            Ok(())
        }
        Some(Value::Str(_)) => Ok(()),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
        None => ed.prompt(Prompt::new(
            if backwards {
                "Find in page backward: "
            } else {
                "Find in page: "
            },
            PromptAction::Command(inv.command.clone()),
        )),
    }
}

fn find_again(ed: &mut Editor, inv: &Invocation, backwards: bool) -> Result<(), WireError> {
    require_web(ed, inv.buffer)?;
    let Some(text) = ed.browser.web.last_find.clone() else {
        return Err(web_error("Nothing has been searched for in a page yet"));
    };
    send_find(ed, inv.buffer, text, backwards);
    Ok(())
}

/// At most this many finds wait for their answers; past it the oldest is forgotten (a
/// host that never answers holds no more).
const FINDS_WAITING: usize = 64;

/// Ask the view of `buffer` to find `text`, remembering what was asked for its answer.
fn send_find(ed: &mut Editor, buffer: BufferId, text: String, backwards: bool) {
    let finds = &mut ed.browser.web.finds;
    if finds.len() == FINDS_WAITING {
        finds.remove(0);
    }
    finds.push((buffer, text.clone()));
    ed.web_command(WebCommand::Find {
        buffer,
        text,
        backwards,
    });
}

pub(crate) fn install(ed: &mut Editor) {
    bar::install(ed);
    ask::install(ed);
    use Effect::{External, Local};

    for layer in [
        WEB_LAYER,
        WEB_NORMAL_LAYER,
        WEB_VISUAL_LAYER,
        WEB_EMACS_LAYER,
        WEB_INSERT_LAYER,
        WEB_PASSTHROUGH_LAYER,
    ] {
        ed.define_layer(layer, WEB_PRECEDENCE);
    }
    ed.define_layer(WEB_HINT_LAYER, WEB_HINT_PRECEDENCE);
    // Emacs's name of a web page's keymap (decision 0125).
    ed.alias_layer("xwidget-webkit-mode-map", WEB_LAYER);
    // See spec/web/browser-security#R40.
    ed.define_core_setting(
        crate::settings::spec(
            WEB_PRIVATE_LOCKDOWN,
            crate::package::SettingKind::Bool,
            Value::Bool(true),
            "Whether pages of the private profile run with Lockdown Mode's limits: no \
             JavaScript JIT, fewer web fonts, media and image formats, no WebGL and other \
             APIs. Applies to the views made after it is set.",
        ),
        None,
    );
    // See spec/web/browser-security#R102.
    ed.define_core_setting(
        crate::settings::spec(
            WEB_FULLSCREEN,
            crate::package::SettingKind::Bool,
            Value::Bool(true),
            "Whether a page may fill the screen after a click or a key press in it (a video's \
             full screen button). ESC leaves. Applies to the views made after it is set.",
        ),
        None,
    );
    // See spec/web/browser-security#R103.
    ed.define_core_setting(
        crate::settings::spec(
            WEB_EXTERNAL_BROWSER,
            crate::package::SettingKind::Str,
            Value::Str(DEFAULT_EXTERNAL_BROWSER.to_owned()),
            "The browser web-browse-with-external-browser opens pages in, by its bundle \
             identifier: com.apple.Safari, org.mozilla.firefox, com.google.Chrome.",
        ),
        Some(check_external_browser),
    );
    download::install(ed);
    extensions::install(ed);
    field_edit::install(ed);

    ed.define_command(
        Command::new(
            WEB_PASS_KEY,
            External,
            "The key goes to the web page: the page has the keyboard (insert state, or a text \
             field of the page has the focus), and only the keys bound in the layer web/insert \
             stay with edom. ESC takes the keyboard back. With an input method on (C-\\) the \
             keys of a sequence such as \\to are composed in edom and the page is sent what \
             they become.",
            here!(),
        )
        .run(|ed, inv| {
            // A host with a keyboard gives the key press itself to its web view and this
            // never runs. Without one (a script driving the editor) the text of the key
            // is typed into the field that has the page's focus.
            require_web(ed, inv.buffer)?;
            let Some(chord) = inv.last_key else {
                return Ok(());
            };
            // The input method composes what it is given; the page gets the result.
            if let Some(composed) = ed.input_method_compose(inv.buffer, chord) {
                return composed;
            }
            if let Some(c) = chord.text() {
                ed.web_type_text(inv.buffer, c.encode_utf8(&mut [0; 4]));
            } else if chord.to_string() == "RET" {
                ed.web_eval(inv.buffer, "window.__edom && __edom.enter()".to_owned());
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-insert",
            External,
            "Give the keyboard to the web page: keys go to the page until ESC. With evil this is \
             insert state.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "i")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_enter_typing(inv.buffer, false);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-passthrough",
            External,
            "Give every key to the web page, ESC, the Command chords and M-x included: for a \
             page that is an application or a game. S-ESC (Shift and Escape) takes the keyboard \
             back.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "I"), (WEB_EMACS_LAYER, "C-c C-a")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_enter_typing(inv.buffer, false);
            if let Some(page) = ed.web_page_mut(inv.buffer) {
                page.passthrough = true;
            }
            ed.set_message("The page has every key. S-ESC takes them back.");
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-focus-field",
            External,
            "Put the page's focus in its first text field and give the keyboard to the page.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "g i"), (WEB_EMACS_LAYER, "C-c C-e")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_eval(
                inv.buffer,
                "window.__edom && __edom.focusFirstField()".to_owned(),
            );
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-normal",
            External,
            "Take the keyboard back from the web page. With evil this is normal state. The \
             page keeps its focus, so a menu or a list of suggestions it shows stays open; \
             ESC again gives the page an ESC.",
            here!(),
        )
        .keys(&[(WEB_INSERT_LAYER, "ESC"), (WEB_PASSTHROUGH_LAYER, "S-ESC")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            // ESC first ends a sequence the input method is composing, and only that.
            let escape = KeyChord::named(edom_protocol::NamedKey::Escape);
            if let Some(key) = inv.last_key.filter(|key| *key == escape) {
                if let Some(composed) = ed.input_method_compose(inv.buffer, key) {
                    return composed;
                }
            }
            ed.web_leave_typing(inv.buffer);
            // The page keeps its focus: no blur, and the web view stays first responder,
            // so what the page shows over itself stays open (WV-0062).
            if let Some(page) = ed.web_page_mut(inv.buffer) {
                page.focus_kept = true;
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-escape",
            External,
            "Give the web page an ESC, as the key would: to close a menu, a dialog or a list \
             of suggestions the page shows over itself. In insert state ESC takes the \
             keyboard back instead (web-normal).",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "ESC")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_command(WebCommand::Key {
                buffer: inv.buffer,
                chord: KeyChord::named(edom_protocol::NamedKey::Escape),
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-scroll-down",
            Local,
            "Scroll the web page down: for as long as the key is held, or with a count three \
             lines times the count.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "j"), (WEB_EMACS_LAYER, "C-n")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_scroll_key(inv, true);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-scroll-up",
            Local,
            "Scroll the web page up: for as long as the key is held, or with a count three lines \
             times the count.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "k"), (WEB_EMACS_LAYER, "C-p")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_scroll_key(inv, false);
            Ok(())
        }),
    );
    for (name, screens, keys, doc) in [
        (
            "web-scroll-half-down",
            0.5,
            &["d", "C-d"][..],
            "Scroll the web page down half a screen, or the count times that.",
        ),
        (
            "web-scroll-half-up",
            -0.5,
            &["u", "C-u"][..],
            "Scroll the web page up half a screen, or the count times that.",
        ),
        (
            "web-scroll-page-down",
            0.9,
            &["C-f"][..],
            "Scroll the web page down a screen, or the count times that.",
        ),
        (
            "web-scroll-page-up",
            -0.9,
            &["C-b"][..],
            "Scroll the web page up a screen, or the count times that.",
        ),
    ] {
        let bindings: Vec<(&str, &str)> = keys.iter().map(|key| (WEB_NORMAL_LAYER, *key)).collect();
        ed.define_command(Command::new(name, Local, doc, here!()).keys(&bindings).run(
            move |ed, inv| {
                require_web(ed, inv.buffer)?;
                #[allow(clippy::cast_precision_loss)]
                ed.web_scroll_screens(inv.buffer, screens * count(inv) as f64);
                Ok(())
            },
        ));
    }
    ed.define_command(
        Command::new(
            "web-zoom-in",
            Local,
            "Show the web page larger. The size is the page buffer's and stays as it navigates.",
            here!(),
        )
        .keys(&[
            (WEB_NORMAL_LAYER, "+"),
            (WEB_NORMAL_LAYER, "s-="),
            (WEB_INSERT_LAYER, "s-="),
            (WEB_EMACS_LAYER, "s-="),
        ])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            let now = ed.web_zoom(inv.buffer).unwrap_or(100);
            let next = WEB_ZOOM_STEPS
                .iter()
                .copied()
                .find(|step| *step > now)
                .unwrap_or(WEB_ZOOM_MAX);
            ed.web_set_zoom(inv.buffer, next);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new("web-zoom-out", Local, "Show the web page smaller.", here!())
            .keys(&[
                (WEB_NORMAL_LAYER, "-"),
                (WEB_NORMAL_LAYER, "s--"),
                (WEB_INSERT_LAYER, "s--"),
                (WEB_EMACS_LAYER, "s--"),
            ])
            .run(|ed, inv| {
                require_web(ed, inv.buffer)?;
                let now = ed.web_zoom(inv.buffer).unwrap_or(100);
                let next = WEB_ZOOM_STEPS
                    .iter()
                    .rev()
                    .copied()
                    .find(|step| *step < now)
                    .unwrap_or(WEB_ZOOM_MIN);
                ed.web_set_zoom(inv.buffer, next);
                Ok(())
            }),
    );
    ed.define_command(
        Command::new(
            "web-zoom-reset",
            Local,
            "Show the web page at its natural size.",
            here!(),
        )
        .keys(&[
            (WEB_NORMAL_LAYER, "="),
            (WEB_NORMAL_LAYER, "s-0"),
            (WEB_INSERT_LAYER, "s-0"),
            (WEB_EMACS_LAYER, "s-0"),
        ])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_set_zoom(inv.buffer, 100);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-reader",
            Local,
            "Open the article of this web page in a buffer of its own, drawn by the editor \
             without the page's navigation, forms and scripts: the text is in the tree, so \
             every motion, search, visual selection and yank works on it, and its links can be \
             followed. The web page stays as it is.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "g r"), (WEB_EMACS_LAYER, "C-c C-r")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_refuse_copying(inv.buffer)?;
            ed.web_open_reader(inv.buffer).map(|_| ())
        }),
    );
    ed.define_command(
        Command::new(
            "web-visual",
            Local,
            "Visual state on a web page: select the page's text with the motion keys (h j k l, \
             w b e, 0 $, { }, ( ), g g, G), y to copy, o to move the other end, ESC to stop. The \
             selection starts at the page's cursor (put there by m, by a match of find or by a \
             click) when that is in view. Otherwise the lines in view are labelled, as m does, \
             and it starts at the one whose label is typed.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "v")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_start_visual(inv.buffer, false);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-visual-line",
            Local,
            "Visual state on a web page, selecting whole lines as they are laid out.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "V"), (WEB_VISUAL_LAYER, "V")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_start_visual(inv.buffer, true);
            Ok(())
        }),
    );
    for (name, direction, unit, keys, what) in [
        (
            "web-select-right",
            "forward",
            "character",
            &["l"][..],
            "one character forward",
        ),
        (
            "web-select-left",
            "backward",
            "character",
            &["h"][..],
            "one character back",
        ),
        (
            "web-select-next-line",
            "forward",
            "line",
            &["j"][..],
            "one line down",
        ),
        (
            "web-select-previous-line",
            "backward",
            "line",
            &["k"][..],
            "one line up",
        ),
        (
            "web-select-forward-word",
            "forward",
            "word",
            &["w", "e"][..],
            "one word forward",
        ),
        (
            "web-select-backward-word",
            "backward",
            "word",
            &["b"][..],
            "one word back",
        ),
        (
            "web-select-line-start",
            "backward",
            "lineboundary",
            &["0", "^"][..],
            "to the start of the line",
        ),
        (
            "web-select-line-end",
            "forward",
            "lineboundary",
            &["$"][..],
            "to the end of the line",
        ),
        (
            "web-select-forward-sentence",
            "forward",
            "sentence",
            &[")"][..],
            "one sentence forward",
        ),
        (
            "web-select-backward-sentence",
            "backward",
            "sentence",
            &["("][..],
            "one sentence back",
        ),
        (
            "web-select-to-end",
            "forward",
            "documentboundary",
            &["G"][..],
            "to the end of the page",
        ),
        (
            "web-select-to-start",
            "backward",
            "documentboundary",
            &["g g"][..],
            "to the start of the page",
        ),
    ] {
        let bindings: Vec<(&str, &str)> = keys.iter().map(|key| (WEB_VISUAL_LAYER, *key)).collect();
        let doc = format!(
            "Move the moving end of the web page's selection {what}, or the count times that."
        );
        ed.define_command(
            Command::new(name, Local, &doc, here!())
                .keys(&bindings)
                .run(move |ed, inv| {
                    require_web(ed, inv.buffer)?;
                    let count = count(inv).clamp(1, 10_000);
                    ed.web_eval(
                        inv.buffer,
                        format!("window.__edom && __edom.select('{direction}', '{unit}', {count})"),
                    );
                    Ok(())
                }),
        );
    }
    for (name, forward, extend, layer, key, doc) in [
        (
            "web-forward-paragraph",
            true,
            false,
            WEB_NORMAL_LAYER,
            "}",
            "Move the web page's cursor to the start of the next paragraph (the next \
             block of text: a p, li, heading, pre, blockquote, table cell or dd, in \
             document order, hidden and empty ones passed over), or the count-th, and \
             scroll it into view. Without a cursor in view, from the top of the view.",
        ),
        (
            "web-backward-paragraph",
            false,
            false,
            WEB_NORMAL_LAYER,
            "{",
            "Move the web page's cursor to the start of its paragraph, or of the one \
             before when it is there already; or the count-th back.",
        ),
        (
            "web-select-forward-paragraph",
            true,
            true,
            WEB_VISUAL_LAYER,
            "}",
            "Move the moving end of the web page's selection to the end of its paragraph, \
             or of the next one when it is there; or the count-th.",
        ),
        (
            "web-select-backward-paragraph",
            false,
            true,
            WEB_VISUAL_LAYER,
            "{",
            "Move the moving end of the web page's selection to the start of its \
             paragraph, or of the one before; or the count-th back.",
        ),
    ] {
        ed.define_command(
            Command::new(name, Local, doc, here!())
                .keys(&[(layer, key)])
                .run(move |ed, inv| {
                    require_web(ed, inv.buffer)?;
                    let count = count(inv).clamp(1, 10_000);
                    ed.web_eval(
                        inv.buffer,
                        format!("window.__edom && __edom.paragraph({forward}, {count}, {extend})"),
                    );
                    Ok(())
                }),
        );
    }
    ed.define_command(
        Command::new(
            "web-select-exchange",
            Local,
            "Exchange the fixed and the moving end of the web page's selection.",
            here!(),
        )
        .keys(&[(WEB_VISUAL_LAYER, "o")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_eval(
                inv.buffer,
                "window.__edom && __edom.selectSwap()".to_owned(),
            );
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-select-yank",
            Local,
            "Put the text selected in the web page in the kill ring and leave visual state. \
             Command-X does it too: a page's text cannot be cut.",
            here!(),
        )
        .keys(&[(WEB_VISUAL_LAYER, "y"), (WEB_VISUAL_LAYER, "s-x")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            // It copies the page's text: R44's reader only (R63).
            ed.web_refuse_copying(inv.buffer)?;
            if let Some(page) = ed.web_page_mut(inv.buffer) {
                page.yanks_asked = page.yanks_asked.saturating_add(1).min(8);
            }
            ed.web_eval(
                inv.buffer,
                "window.__edom && __edom.selectYank()".to_owned(),
            );
            ed.web_leave_visual(inv.buffer);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-visual-end",
            Local,
            "Leave visual state on a web page. The next selection starts where this one ended.",
            here!(),
        )
        .keys(&[
            (WEB_VISUAL_LAYER, "ESC"),
            (WEB_VISUAL_LAYER, "v"),
            (WEB_VISUAL_LAYER, "C-g"),
        ])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_eval(inv.buffer, "window.__edom && __edom.selectEnd()".to_owned());
            ed.web_leave_visual(inv.buffer);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-scroll-top",
            Local,
            "Scroll the web page to its top.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "g g"), (WEB_EMACS_LAYER, "M-<")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_eval(
                inv.buffer,
                "window.__edom && __edom.scrollTo(false)".to_owned(),
            );
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-scroll-bottom",
            Local,
            "Scroll the web page to its end.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "G"), (WEB_EMACS_LAYER, "M->")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_eval(
                inv.buffer,
                "window.__edom && __edom.scrollTo(true)".to_owned(),
            );
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-find",
            Local,
            "Read a string and find its next occurrence in the web page, with the web view's \
             own find: the match is selected and scrolled to. Case is ignored.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "/"), (WEB_EMACS_LAYER, "C-s")])
        .run(|ed, inv| find(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "web-find-backward",
            Local,
            "Read a string and find its previous occurrence in the web page.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "?"), (WEB_EMACS_LAYER, "C-r")])
        .run(|ed, inv| find(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "web-find-next",
            Local,
            "Find the next occurrence of the string last searched for in a web page.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "n")])
        .run(|ed, inv| find_again(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "web-find-previous",
            Local,
            "Find the previous occurrence of the string last searched for in a web page.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "N")])
        .run(|ed, inv| find_again(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "web-hint",
            Local,
            "Label what can be followed or pressed in the visible part of the web page (links, \
             buttons, form fields). Typing a label follows it; ESC gives up.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "f"), (WEB_EMACS_LAYER, "C-c C-f")])
        .run(|ed, inv| ed.web_start_hints(inv.buffer, HintsFor::Clicking)),
    );
    ed.define_command(
        Command::new(
            "web-hint-new-buffer",
            Local,
            "Label the links in the visible part of the web page. Typing a label opens that link \
             in a page buffer of its own, in this page's profile, and this page stays shown, as \
             a browser opens a link in a background tab. ESC gives up.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "F"), (WEB_EMACS_LAYER, "C-c C-o")])
        .run(|ed, inv| ed.web_start_hints(inv.buffer, HintsFor::NewBuffer)),
    );
    ed.define_command(
        Command::new(
            "web-mark",
            Local,
            "Label the start of every line of text in view of the web page. Typing a label puts \
             the page's cursor there, without clicking anything; v then selects from it. ESC \
             gives up.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "m"), (WEB_EMACS_LAYER, "C-c C-v")])
        .run(|ed, inv| ed.web_start_hints(inv.buffer, HintsFor::Marks { select: None })),
    );
    ed.define_command(
        Command::new(
            "web-hint-key",
            External,
            "Type one character of a hint's label. When the label is complete the element is \
             clicked: a link is followed, a button pressed, a field focused.",
            here!(),
        )
        .run(|ed, inv| {
            let Some(c) = inv.last_key.and_then(|chord| chord.text()) else {
                return Ok(());
            };
            if let Some(hinting) = ed.browser.web.hinting.as_mut() {
                hinting.typed.push(c.to_ascii_lowercase());
            }
            ed.web_hint_progress();
            Ok(())
        }),
    );
    ed.define_command(
        Command::new("web-hint-cancel", Local, "Stop showing hints.", here!())
            .keys(&[(WEB_HINT_LAYER, "ESC"), (WEB_HINT_LAYER, "C-g")])
            .run(|ed, _| {
                ed.web_end_hints(true);
                ed.set_message("Quit");
                Ok(())
            }),
    );
    for c in 'a'..='z' {
        ed.bind_key_str(WEB_HINT_LAYER, &c.to_string(), "web-hint-key")
            .expect("the hint layer is defined");
    }
    for (name, action, key, doc) in [
        (
            "web-copy",
            WebEdit::Copy,
            "s-c",
            "Copy the page's selection, or the focused field's, to the clipboard (Command-C).",
        ),
        (
            "web-cut",
            WebEdit::Cut,
            "s-x",
            "Cut the selection of the page's focused field to the clipboard (Command-X).",
        ),
        (
            "web-paste",
            WebEdit::Paste,
            "s-v",
            "Paste the clipboard into the page's focused field (Command-V).",
        ),
        (
            "web-select-all",
            WebEdit::SelectAll,
            "s-a",
            "Select all of the page, or of its focused field (Command-A).",
        ),
    ] {
        let effect = if action == WebEdit::Copy || action == WebEdit::SelectAll {
            Effect::Local
        } else {
            // Typing into a page acts on the site.
            Effect::External
        };
        let insert_only = [(WEB_INSERT_LAYER, key)];
        let both = [(WEB_LAYER, key), (WEB_INSERT_LAYER, key)];
        ed.define_command(
            Command::new(name, effect, doc, here!())
                .keys(
                    // Command-X cuts while typing in a field and copies in visual state; in a
                    // page's normal state it is the global `cut-selection`, which has nothing
                    // to cut there.
                    if action == WebEdit::Cut {
                        &insert_only
                    } else {
                        &both
                    },
                )
                .run(move |ed, inv| {
                    if !ed.is_web_page(inv.buffer) {
                        return Err(web_error("This buffer does not show a web page"));
                    }
                    if action == WebEdit::Copy {
                        ed.web_refuse_copying(inv.buffer)?;
                    }
                    if action == WebEdit::Paste {
                        // edom types its clipboard (the newest kill, which follows the
                        // system's) into the page's field itself: WebKit's paste: needs the
                        // view to hold the window's keyboard focus, which edom keeps.
                        let Some(text) = ed.kill_ring.last().cloned() else {
                            ed.set_message("Nothing to paste");
                            return Ok(());
                        };
                        // From normal state only into the field the owner chose and has
                        // not left (browser-security R76).
                        let typing = ed.web_has_keys(inv.buffer);
                        ed.web_eval(
                            inv.buffer,
                            format!(
                                "window.__edom && __edom.paste({}, {typing})",
                                js_string(&text)
                            ),
                        );
                        return Ok(());
                    }
                    ed.web_command(WebCommand::Edit {
                        buffer: inv.buffer,
                        action,
                    });
                    Ok(())
                }),
        );
    }
    // Command-Y pastes, as Emacs's yank does; `p` and `P` in normal state paste into the
    // field that last had the focus.
    for layer in [WEB_LAYER, WEB_INSERT_LAYER] {
        ed.bind_key_str(layer, "s-y", "web-paste")
            .expect("the web layers are defined");
    }
    for key in ["p", "P"] {
        ed.bind_key_str(WEB_NORMAL_LAYER, key, "web-paste")
            .expect("the web normal layer is defined");
    }
    ed.define_command(
        Command::new(
            "web-copy-url",
            Local,
            "Put the URL of the web page in the kill ring.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "y y"), (WEB_EMACS_LAYER, "C-c C-w")])
        .run(|ed, inv| {
            let Some(url) = ed.page(inv.buffer).map(|page| page.url().to_owned()) else {
                return Err(web_error("This buffer does not show a page"));
            };
            ed.web_refuse_copying(inv.buffer)?;
            ed.kill_ring.push(url.clone());
            // The address as R12 shows it; what was copied is the page's whole address
            // (browser-security R90).
            let shown = shown_url(&url);
            if shown == url {
                ed.set_message(format!("Copied {url}"));
            } else {
                ed.set_message(format!("Copied {shown} (the address carries a user name)"));
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-browse-with-external-browser",
            External,
            "Open the web page in another browser, Safari unless web-external-browser names \
             one: for what macOS lets only that browser do, such as signing in with Touch ID \
             or a passkey. On Apple's sign-in page, open the page that led to it.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "&"), (WEB_EMACS_LAYER, "C-c &")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            let url = ed
                .web_external_url(inv.buffer)
                .filter(|url| matches!(url.scheme(), "http" | "https"))
                .ok_or_else(|| web_error("Only http and https pages open in another browser"))?;
            let application = ed.web_external_browser();
            let shown = shown_url(url.as_str());
            ed.web_command(WebCommand::OpenExternally {
                url: url.to_string(),
                application: application.clone(),
            });
            ed.set_message(format!("Opening {shown} in {application}"));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-yank-text",
            Local,
            "Put the text of the web page, as the editor mirrors it, in the kill ring.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "y t"), (WEB_EMACS_LAYER, "C-c C-t")])
        .run(|ed, inv| {
            require_web(ed, inv.buffer)?;
            ed.web_refuse_copying(inv.buffer)?;
            let text = ed.buf(inv.buffer)?.text();
            let chars = text.chars().count();
            ed.kill_ring.push(text);
            ed.set_message(format!("Copied the page's text ({chars} characters)"));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-click",
            External,
            "Click the element of the web page the cursor is in, or, called from Lisp with a \
             node id, the element that node mirrors: a link is followed, a button pressed, a \
             text field focused.",
            here!(),
        )
        .run(|ed, inv| {
            let node = node_argument(ed, inv, 0)?;
            ed.web_click(node)
        }),
    );
    ed.define_command(
        Command::new(
            "web-focus",
            External,
            "Give the web page's focus to the element the cursor is in, or to the element the \
             node id given as an argument mirrors, and scroll it into view.",
            here!(),
        )
        .run(|ed, inv| {
            let node = node_argument(ed, inv, 0)?;
            ed.web_focus_node(node)
        }),
    );
    ed.define_command(
        Command::new(
            "web-set-value",
            External,
            "Set the value of a form field of the web page, as typing it would. Arguments: the \
             id of the node that mirrors the field, and the value.",
            here!(),
        )
        .run(|ed, inv| {
            let node = node_argument(ed, inv, 0)?;
            let Some(Value::Str(value)) = inv.args.get(1) else {
                return Err(WireError::new(
                    BAD_INPUT,
                    "web-set-value takes a node id and a string",
                ));
            };
            ed.web_set_value(node, value)
        }),
    );

    // Keys that stay with edom while the page has the keyboard, besides ESC: moving
    // between workspaces, running a command by name, and reloading the page (WV-0041).
    // An init file binds more here (workspace, buffer and window keys, say; decision
    // 0035).
    for (key, command) in [
        ("M-x", "execute-extended-command"),
        ("s-r", "browse-reload"),
        ("<f5>", "browse-reload"),
        ("s-R", "browse-reload-from-origin"),
    ] {
        if ed.command(command).is_some() {
            ed.bind_key_str(WEB_INSERT_LAYER, key, command)
                .expect("the layer is defined");
        }
    }
}

/// The node a command acts on: argument `at` if it is a node id, else the focused node.
fn node_argument(ed: &Editor, inv: &Invocation, at: usize) -> Result<NodeId, WireError> {
    match inv.args.get(at) {
        Some(Value::Int(node)) => u64::try_from(*node)
            .map_err(|_| WireError::new(BAD_INPUT, format!("{node} is not a node id"))),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a node id, not {other:?}", inv.command),
        )),
        None => Ok(ed.focus_in(inv.buffer)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: web/browser#R36
    #[test]
    fn removing_an_element_forgets_the_places_of_those_below_it() {
        let parsed = Sexp::parse(r#"((o 1 "body") (o 2 "div") (o 3 "p") "x" c c c)"#).unwrap();
        let mut roots = decode_items(parsed.as_list().unwrap()).unwrap();
        let tree = crate::Tree::new();
        let fragment = Fragment::build(&tree.ids(), roots.remove(0), Authority::Mirrored);
        let mut shadow = Shadow::of("doc", &fragment);
        assert_eq!(shadow.places.len(), 3);
        let div = shadow.places[&2].0;
        shadow.remove(div);
        let left: Vec<u32> = shadow.places.keys().copied().collect();
        assert_eq!(left, [1], "the div's and the p's places are gone");
    }

    // spec: web/browser#R32
    #[test]
    fn items_decode_to_trees() {
        let parsed =
            Sexp::parse(r#"((o 1 "body") (o 2 "a" "href" "https://e.x/") "go" c "tail" c)"#)
                .unwrap();
        let roots = decode_items(parsed.as_list().unwrap()).unwrap();
        assert_eq!(roots.len(), 1);
        let NodeSpec::Element {
            name,
            attrs,
            children,
        } = &roots[0]
        else {
            panic!("an element");
        };
        assert_eq!(name, "body");
        assert_eq!(attrs, &[(WEB_ID_ATTR.to_owned(), "1".to_owned())]);
        assert_eq!(children.len(), 2);
        assert_eq!(children[1], NodeSpec::Text("tail".to_owned()));
    }

    // spec: web/browser#R32
    #[test]
    fn elements_left_open_are_closed_and_bad_items_refused() {
        let parsed = Sexp::parse(r#"((o 1 "body") (o 2 "p") "cut")"#).unwrap();
        let roots = decode_items(parsed.as_list().unwrap()).unwrap();
        assert_eq!(roots.len(), 1);
        for bad in [r"(c)", r#"((o "x" "p"))"#, r#"((o 1 "p" "odd"))"#, r"(7)"] {
            let parsed = Sexp::parse(bad).unwrap();
            assert!(decode_items(parsed.as_list().unwrap()).is_err(), "{bad}");
        }
    }

    // spec: web/browser#R183
    #[test]
    fn items_nested_deeper_than_the_bound_are_refused() {
        let nested = |depth: usize| {
            let mut text = String::from("(");
            for id in 1..=depth {
                text.push_str(&format!("(o {id} \"div\") "));
            }
            text.push_str("\"x\")");
            Sexp::parse(&text).unwrap()
        };
        assert!(decode_items(nested(MIRROR_MAX_DEPTH).as_list().unwrap()).is_ok());
        let error = decode_items(nested(MIRROR_MAX_DEPTH + 1).as_list().unwrap()).unwrap_err();
        assert!(error.contains("nest more than 512"), "{error}");
    }

    // spec: web/browser#R32
    #[test]
    fn a_page_cannot_claim_an_id() {
        let parsed = Sexp::parse(r#"((o 5 "p" "edom-id" "99"))"#).unwrap();
        let roots = decode_items(parsed.as_list().unwrap()).unwrap();
        let NodeSpec::Element { attrs, .. } = &roots[0] else {
            panic!("an element");
        };
        assert_eq!(attrs, &[(WEB_ID_ATTR.to_owned(), "5".to_owned())]);
    }

    // spec: web/browser#R24, web/browser#R140
    #[test]
    fn a_message_of_more_items_than_the_bound_is_dropped() {
        let message = |texts: usize| {
            let mut text = String::from(r#"(snap "1-1" 1 (o 1 "body")"#);
            for _ in 0..texts {
                text.push_str(r#" "x" (o 2 "br") c"#);
            }
            text.push_str(" c)");
            text
        };
        let tree = crate::Tree::new();
        let mut shadow = None;
        // The body and `n` pairs of a text and an element: 2n + 1 items, closes uncounted.
        let at_bound = message((MIRROR_MAX_NODES - 1) / 2);
        assert!(matches!(
            build(&at_bound, &tree.ids(), &mut shadow),
            Built::Snapshot { .. }
        ));
        let over = message(MIRROR_MAX_NODES / 2);
        let Built::Bad(why) = build(&over, &tree.ids(), &mut shadow) else {
            panic!("a message over the bound is refused");
        };
        assert!(why.contains("more than 20000"), "{why}");
        // A patch's parts count together.
        let mut patch = String::from(r#"(patch "1-1""#);
        for part in 0..2 {
            patch.push_str(&format!(" ({} (o {} \"p\")", 10 + part, 10 + part));
            for _ in 0..MIRROR_MAX_NODES / 2 {
                patch.push_str(r#" "x""#);
            }
            patch.push_str(" c)");
        }
        patch.push(')');
        assert!(matches!(
            build(&patch, &tree.ids(), &mut shadow),
            Built::Bad(_)
        ));
    }

    // spec: web/browser#R42
    #[test]
    fn strings_for_scripts_are_escaped() {
        assert_eq!(js_string("a\"b\\c\n"), r#""a\"b\\c\n""#);
        // A `<` is written as an escape, so that the string cannot end a script element.
        assert_eq!(js_string("</script>"), format!("\"{}u003c/script>\"", '\\'));
    }

    /// One poll applies a bounded number of a page's messages and carries the rest over
    /// (spec/web/browser-security.md#R78).
    // spec: web/browser-security#R78
    #[test]
    fn a_poll_applies_a_bounded_number_of_messages() {
        let mut ed = Editor::new();
        ed.set_fetcher(std::sync::Arc::new(crate::MemNet::new()));
        ed.set_web_host(true);
        let page = ed.browse("https://busy.example/").unwrap();
        let count = 3 * WEB_POLL_MESSAGES;
        for i in 0..count {
            ed.web_event(
                page,
                WebEvent::Message(format!(r#"(focus "8000-1" {} 0 0)"#, i % 2)),
            );
        }
        let start = Instant::now();
        loop {
            let built = ed
                .browser
                .web
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len();
            if built == count {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{built} built");
            std::thread::sleep(Duration::from_millis(1));
        }
        ed.web_poll();
        let left = ed
            .browser
            .web
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        assert!(left > 0, "one poll applied all {count} messages");
        assert!(left <= count - WEB_POLL_MESSAGES.min(1), "{left}");
        while ed.web_poll() {}
        let left = ed
            .browser
            .web
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        assert_eq!(left, 0);
    }
}
