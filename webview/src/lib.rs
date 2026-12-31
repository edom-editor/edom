//! The macOS system web view (WKWebView) behind a safe interface.
//!
//! A front end with an AppKit window makes one [`WebViews`], which puts web views into the
//! window's content view as native subviews, places them, drives them, and reports what
//! they do as [`Event`]s. Nothing here knows about the editor: the shell translates between
//! this and the engine's host interface (`docs/engine.md`, "Web surfaces").
//!
//! **Nothing here waits for a page.** WebKit runs pages in other processes. Every call
//! that involves one (loading, script evaluation, find, snapshot) returns at once and
//! answers later with an [`Event`]; the properties read synchronously (`URL`, `title`, the
//! back-forward list) are state the UI process already has.
//!
//! All Objective-C calls are in [`mac`], the one module of the crate where `unsafe` is
//! allowed. On other systems the crate has only the plain types.

use std::path::PathBuf;

pub mod guard;
#[cfg(target_os = "macos")]
mod holes;
pub mod jar;
pub mod legacy;
pub mod open;
pub mod pdf;
pub mod sitedata;

pub use jar::{Cookie, SameSite};
pub use open::OpenRequest;
pub use pdf::{
    PdfColours, PdfLinkInfo, PdfOutlineEntry, PdfReveal, PdfSpan, PdfTarget, PdfViewEvent,
};

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::{
    activate_application, application_state, compile_rule_list, extensions_supported,
    find_web_extensions, hide_application, ignore_unknown_arguments, in_event_tracking,
    insert_as_system, keep_system_text, on_system_quit, open_in_application, option_key_held,
    reply_system_quit, run_plain_window, secure_input_on, set_accessible, set_secure_input, spell,
    take_system_text, verify_code_signature, visibility_problem, voice_over_on, webkit_version,
    windows_of_process, AppState, Clipboard, Keychain, Pasted, PlainWindow, ServerWindow, WebViews,
};

/// What a window's view exposes to the system's accessibility API (VoiceOver), as the
/// editor says it ([`set_accessible`] on macOS; spec/shell/app.md#R114 to #R119).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accessible {
    /// What the text area is called: the buffer's name.
    pub label: String,
    /// The text exposed: the lines around point.
    pub text: String,
    /// The selection in `text`, in UTF-16 code units: start and length.
    pub selection: (usize, usize),
    /// The line of `text` the insertion point is on, from 0.
    pub insertion_line: usize,
    pub mode_line: String,
    pub echo: String,
    /// The echo area is a prompt (its question and input), not a message.
    pub prompt: bool,
    /// The echo area is a secret prompt: a secure field with no value, `echo` its question.
    pub echo_secret: bool,
    /// The height of a line of the echo area and the mode line, in points.
    pub line_height: u32,
}

/// A persistent store per saved profile, sealed at rest (WV-0059, [`sitedata`]).
#[cfg(target_os = "macos")]
pub use mac::{exclude_from_backup, persistent_stores_supported, website_data_stores_dir};

/// The system's spell checker (NSSpellChecker); nothing on other systems.
#[cfg(not(target_os = "macos"))]
pub mod spell {
    pub fn languages() -> Vec<String> {
        Vec::new()
    }
    pub fn resolve_language(_language: &str) -> Option<String> {
        None
    }
    pub fn misspelled(_words: &[String], _language: Option<&str>) -> Vec<usize> {
        Vec::new()
    }
    pub fn suggestions(_word: &str, _language: Option<&str>) -> Vec<String> {
        Vec::new()
    }
}

/// Names a web view. The host chooses the numbers.
pub type ViewId = u64;

/// What a web view shows, as far as the UI process knows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageState {
    pub url: Option<String>,
    pub title: Option<String>,
    pub loading: bool,
    /// The view's back-forward list, oldest first, and which entry is shown. WebKit owns
    /// it; this is a copy.
    pub history: Vec<String>,
    pub index: usize,
}

/// Why a [`Event::State`] is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// A navigation began.
    Started,
    /// The first bytes of the new document arrived; the URL is now the new page's.
    Committed,
    /// The document and its subresources have loaded.
    Finished,
    /// Asked for with [`WebViews::refresh`], or the navigation failed.
    Changed,
}

/// An Edit menu action on a view ([`WebViews::edit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditAction {
    Copy,
    Cut,
    Paste,
    SelectAll,
}

/// How a link clicked with Command is to open ([`Event::Policy`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewBuffer {
    /// Command-Shift: show the new buffer; Command alone keeps the page shown.
    pub show: bool,
}

/// Something a web view did. Taken with [`WebViews::take_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A mouse's back or forward side button was pressed over the view (`forward`).
    /// Nothing else happens with the press: the host moves the page's history.
    Navigate { view: ViewId, forward: bool },
    /// The left mouse button went down over the view (a web view or a PDF view). The
    /// press goes on to the view; the host may select the window the view is in.
    Pressed { view: ViewId },
    /// WebKit is about to navigate and waits for [`WebViews::decide`] with `request`.
    Policy {
        view: ViewId,
        request: u64,
        url: String,
        main_frame: bool,
        /// The navigation asks for a new window (`target=_blank`, `window.open`). No
        /// window is made; the host may load the URL somewhere itself.
        new_window: bool,
        /// A link clicked with Command (Command-Shift: `show`), as a browser opens it in
        /// a tab of its own. Not set for other navigations.
        new_buffer: Option<NewBuffer>,
        /// The request's HTTP method (`GET`, `POST`, ...).
        method: String,
    },
    State {
        view: ViewId,
        phase: Phase,
        state: PageState,
    },
    Failed {
        view: ViewId,
        url: Option<String>,
        message: String,
        /// The error's code in `NSURLErrorDomain` (`-1004`, cannot connect to the host;
        /// `-1202`, an untrusted certificate), or `None` for an error of another domain.
        code: Option<i64>,
    },
    /// A string the injected script posted.
    Message { view: ViewId, body: String },
    /// The answer to [`WebViews::find`].
    Found { view: ViewId, found: bool },
    /// The answer to [`WebViews::snapshot`].
    Snapshot {
        view: ViewId,
        path: PathBuf,
        error: Option<String>,
    },
    /// The process that ran the page died.
    Terminated { view: ViewId },
    /// How far the view has come in loading its page, in thousandths (WebKit's
    /// `estimatedProgress`, observed, so it comes as it changes and costs nothing between).
    Progress { view: ViewId, per_mille: u16 },
    /// The page fills the screen, or is on its way there or back (`on`), or it is back in
    /// the window (WebKit's `fullscreenState`): the host places its views again.
    Fullscreen { view: ViewId, on: bool },
    /// What the view knows about how the document it shows arrived: whether every
    /// resource came over a secure connection (`hasOnlySecureContent`), and when the
    /// document came over TLS the subject of each certificate of the server's chain, leaf
    /// first (`serverTrust`). WebKit has already checked the chain: with no delegate for
    /// authentication challenges, a certificate it does not trust fails the navigation.
    /// Reported after every [`Event::State`] but those of [`Phase::Started`], and when
    /// insecure content arrives later.
    Security {
        view: ViewId,
        only_secure: bool,
        certificates: Option<Vec<String>>,
    },
    /// A navigation of `view` to a local or private `host` ([`guard::is_local_host`])
    /// failed because WebKit does not trust its certificate (self-signed, a private CA):
    /// the SHA-256 of the server's own certificate, hex, and its subject. The owner may pin
    /// it ([`WebViews::set_certificate_pins`], SEC-0076). Never sent for a public host.
    UntrustedCertificate {
        view: ViewId,
        host: String,
        fingerprint: String,
        subject: String,
    },
    /// What became of a rule list given to [`WebViews::set_rule_lists`]: it is in force
    /// (`Ok`, with whether it was found compiled already), or it is not, and why. `took`
    /// is the time from the request to WebKit's answer.
    RuleList {
        id: String,
        result: Result<bool, String>,
        took: std::time::Duration,
    },
    /// The cookies given to [`WebViews::open_profile`] are in the profile's store, and its
    /// views have started loading.
    ProfileReady { profile: String },
    /// The cookies of a profile's store changed (WebKit's cookie observer).
    CookiesChanged { profile: String },
    /// The answer to [`WebViews::fetch_cookies`]: every cookie of the profile's store.
    Cookies {
        profile: String,
        cookies: Vec<Cookie>,
    },
    /// The answer to [`WebViews::fetch_site_data`]: the sites the profile's store holds
    /// data for.
    SiteData {
        profile: String,
        sites: Vec<SiteData>,
    },
    /// The answer to [`WebViews::clear_site_data`]: the sites whose data was removed.
    SiteDataCleared { profile: String, sites: Vec<String> },
    /// A page asks something of the person (the UI delegate, P-01): WebKit waits for
    /// [`WebViews::answer`] with `request`, and the page waits with it; nothing else does.
    /// `origin` is the security origin of the frame that asks (`https://bank.example`,
    /// with the port when it is not the scheme's).
    Ask {
        view: ViewId,
        request: u64,
        origin: String,
        main_frame: bool,
        question: Question,
    },
    /// A page opened a window (`target=_blank`, or `window.open` after a click or a key):
    /// WebKit was given a new web view, `view`, which loads `url` with the opener's
    /// profile and keeps `window.opener`. The host gives it a page of its own with
    /// [`WebViews::adopt`], or ends it with [`WebViews::destroy`].
    Popup {
        opener: ViewId,
        view: ViewId,
        url: String,
    },
    /// The page closed its own window (`window.close()`, which WebKit allows for windows a
    /// script opened).
    Closed { view: ViewId },
    /// The view downloaded a response of its main frame instead of showing it (one it
    /// cannot show, one sent as an attachment, or a PDF while [`WebViews::set_capture_pdf`]
    /// is on for the view) to `path`, a file of its own in a directory of its own under
    /// `edom-downloads` in the temporary directory. The host owns the file from now on.
    Downloaded {
        view: ViewId,
        url: Option<String>,
        path: PathBuf,
        mime: Option<String>,
        /// The name the server or the URL suggested.
        name: String,
        /// The page's URL when the download began (spec/web/browser-security.md#R79).
        page: Option<String>,
    },
    /// A download of the view failed or was cancelled.
    DownloadFailed {
        view: ViewId,
        url: Option<String>,
        message: String,
    },
    /// The answer to [`WebViews::open_extension`]: what the extension is and asks for, or
    /// why WebKit would not read it.
    ExtensionOpened {
        id: String,
        result: Result<ExtensionInfo, String>,
    },
    /// The answer to [`WebViews::start_extension`]: the extension is loaded in the
    /// profile's controller and its background content runs, or why not.
    ExtensionStarted {
        id: String,
        profile: String,
        result: Result<(), String>,
    },
    /// An extension wants a new tab (`tabs.create`, `windows.create`, its options page):
    /// WebKit waits for [`WebViews::complete_tab_request`] with `request`. `url` is `None`
    /// for an empty tab.
    ExtensionOpenTab {
        request: u64,
        id: String,
        profile: String,
        url: Option<String>,
        active: bool,
    },
    /// An extension asked for something to be done with the tab of `view`.
    ExtensionTab { view: ViewId, action: TabAction },
    /// An extension asks for more than it was granted: WebKit waits for
    /// [`WebViews::answer_extension`] with `request`. `view` is the tab it asks in.
    ExtensionAsk {
        request: u64,
        id: String,
        profile: String,
        view: Option<ViewId>,
        question: ExtensionQuestion,
    },
    /// The text of an extension's toolbar badge changed (empty for none).
    ExtensionBadge {
        id: String,
        profile: String,
        text: String,
    },
    /// An extension asked for its popup to be shown (`action.openPopup()`).
    ExtensionPopupWanted { id: String, profile: String },
    /// The popup shown with [`WebViews::show_extension_popup`] went (the extension
    /// closed it).
    ExtensionPopupClosed,
    /// What the PDF view `view` did ([`WebViews::pdf_open`]).
    Pdf { view: ViewId, event: PdfViewEvent },
    /// The main frame of web view `view` navigated to a PDF (its response was one,
    /// [`pdf::is_pdf_response`]), and the PDF was downloaded with the view's own data
    /// store (its cookies) into `path`, a new file of the directory given to
    /// [`WebViews::set_pdf_downloads`], readable by this user only. The view stays on the
    /// page it showed. The host owns the file.
    PdfDownloaded {
        view: ViewId,
        url: String,
        path: PathBuf,
    },
    /// Downloading the PDF `view` navigated to failed.
    PdfDownloadFailed {
        view: ViewId,
        url: String,
        message: String,
    },
    /// The share started with [`WebViews::share`] as `request` is over.
    Share { request: u64, end: ShareEnd },
}

/// What [`WebViews::share`] shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareItem {
    /// A web address, shared as an `NSURL`.
    Url(String),
    /// A local file, shared as a file URL: the receiver sees its file name.
    File(PathBuf),
}

/// Where [`WebViews::share`] sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareService {
    /// The system's share picker (`NSSharingServicePicker`): the person chooses.
    Picker,
    /// AirDrop (`NSSharingServiceNameSendViaAirDrop`), without the picker.
    AirDrop,
}

/// How a share ended ([`Event::Share`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareEnd {
    /// The service of this title sent it.
    Shared { service: String },
    /// The service could not send it, and said why.
    Failed(String),
    /// The picker was closed with nothing chosen, or the service's window without
    /// sending.
    Cancelled,
}

/// What an extension asks to do with one of its tabs ([`Event::ExtensionTab`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabAction {
    /// Make the tab the one shown (`tabs.update` with `active`, `tabs.highlight`).
    Activate,
    /// Close it (`tabs.remove`).
    Close,
    /// Load `url` in it (`tabs.update` with `url`), for extension `id`: the editor decides
    /// whether it may, as for a new tab (spec/web/browser-security.md#R86), and loads it.
    Load { id: String, url: String },
}

/// What an extension asks for beyond what it was granted ([`Event::ExtensionAsk`]); each
/// is answered with the subset allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionQuestion {
    /// API permissions (`permissions.request`), by name.
    Permissions(Vec<String>),
    /// Access to these URLs.
    Urls(Vec<String>),
    /// Access to these match patterns.
    Patterns(Vec<String>),
}

/// What an extension is and asks for, as WebKit read it ([`Event::ExtensionOpened`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtensionInfo {
    pub name: String,
    pub version: String,
    /// The API permissions it asks for, sorted.
    pub permissions: Vec<String>,
    /// The match patterns it asks for: its host permissions and its content scripts'.
    pub patterns: Vec<String>,
    /// What it may ask for later.
    pub optional_permissions: Vec<String>,
    pub optional_patterns: Vec<String>,
    /// It has a toolbar action (`action`, `browser_action` or `page_action`).
    pub action: bool,
    /// What WebKit found wrong with it, but not so wrong that it would not read it.
    pub errors: Vec<String>,
    /// A fresh random identifier for the extension's base URL and storage
    /// (`webkit-extension://<id>/`), for a host that enables it for the first time.
    pub fresh_id: String,
}

/// What an extension is granted and denied when it is started
/// ([`WebViews::start_extension`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtensionGrants {
    /// The identifier of its base URL and storage; the same every run.
    pub unique_id: String,
    pub granted_permissions: Vec<String>,
    pub denied_permissions: Vec<String>,
    pub granted_patterns: Vec<String>,
    pub denied_patterns: Vec<String>,
}

/// A Safari web extension found in an installed application
/// ([`find_web_extensions`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundExtension {
    /// The app extension bundle (`….app/Contents/PlugIns/….appex`).
    pub path: PathBuf,
    /// Its bundle identifier.
    pub bundle_id: String,
    /// Its display name, or its bundle name.
    pub name: String,
    /// The name of the application it is in (without `.app`).
    pub app: String,
    /// Its short version string.
    pub version: String,
    /// Its code signature: valid, with the team that signed it (`None`: signed ad hoc,
    /// accepted only where the caller said so), or why it was refused.
    pub signature: Result<Option<String>, String>,
}

/// The id of the extension popup's web view while one is shown
/// ([`WebViews::show_extension_popup`]): a key filter may give the keyboard to it.
pub const EXTENSION_POPUP_VIEW: ViewId = 1 << 47;

impl Event {
    /// The web view the event is about, if it is about one.
    pub fn view_mut(&mut self) -> Option<&mut ViewId> {
        match self {
            Event::Policy { view, .. }
            | Event::State { view, .. }
            | Event::Failed { view, .. }
            | Event::Message { view, .. }
            | Event::Found { view, .. }
            | Event::Snapshot { view, .. }
            | Event::Terminated { view }
            | Event::Progress { view, .. }
            | Event::Fullscreen { view, .. }
            | Event::Security { view, .. }
            | Event::UntrustedCertificate { view, .. }
            | Event::Ask { view, .. }
            | Event::Popup { view, .. }
            | Event::Closed { view }
            | Event::Downloaded { view, .. }
            | Event::DownloadFailed { view, .. }
            | Event::Navigate { view, .. }
            | Event::Pressed { view }
            | Event::Pdf { view, .. }
            | Event::PdfDownloaded { view, .. }
            | Event::PdfDownloadFailed { view, .. }
            | Event::ExtensionTab { view, .. } => Some(view),
            Event::ExtensionAsk { view, .. } => view.as_mut(),
            Event::RuleList { .. }
            | Event::ProfileReady { .. }
            | Event::CookiesChanged { .. }
            | Event::Cookies { .. }
            | Event::SiteData { .. }
            | Event::SiteDataCleared { .. }
            | Event::ExtensionOpened { .. }
            | Event::ExtensionStarted { .. }
            | Event::ExtensionOpenTab { .. }
            | Event::ExtensionBadge { .. }
            | Event::ExtensionPopupWanted { .. }
            | Event::ExtensionPopupClosed
            | Event::Share { .. } => None,
        }
    }
}

/// What a page asks of the person ([`Event::Ask`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// The camera, the microphone or both (`getUserMedia`).
    Media { camera: bool, microphone: bool },
    /// The device's orientation and motion.
    Motion,
    /// `alert(text)`: answered with [`Answer::Done`].
    Alert(String),
    /// `confirm(text)`: answered with [`Answer::Yes`].
    Confirm(String),
    /// `prompt(text, default)`: answered with [`Answer::Text`].
    Prompt { text: String, default: String },
    /// An `<input type=file>` wants files: answered with [`Answer::Files`].
    Files { multiple: bool, directories: bool },
}

/// The answer to a [`Question`]. An answer of the wrong kind counts as a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Grant or deny a permission; for `confirm`, OK or Cancel.
    Yes(bool),
    /// The alert was seen.
    Done,
    /// What was typed at a `prompt`, or `None` for Cancel.
    Text(Option<String>),
    /// The files chosen; none for Cancel.
    Files(Vec<PathBuf>),
}

/// The WebKit settings of a view that the security plan names (P-05), as read back from
/// the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `WKPreferences.fraudulentWebsiteWarningEnabled`: Safe Browsing's warnings.
    pub fraud_warnings: bool,
    /// `WKWebView.isInspectable`: whether Safari's Web Inspector may attach.
    pub inspectable: bool,
    /// `WKPreferences.javaScriptCanOpenWindowsAutomatically`: whether a script may open
    /// a window without a click or a key press.
    pub scripts_open_windows: bool,
    /// `WKWebViewConfiguration.upgradeKnownHostsToHTTPS`.
    pub upgrade_known_hosts: bool,
    /// `WKPreferences.isElementFullscreenEnabled`: whether a page may fill the screen
    /// after a click or a key press ([`WebViews::set_fullscreen`]).
    pub element_fullscreen: bool,
    /// `WKWebpagePreferences.isLockdownModeEnabled` of the view's configuration: on for
    /// a private page while `web-private-lockdown` is (spec/web/browser-security.md Q10).
    pub lockdown: bool,
    /// The application name the user agent ends with (`Version/26.1 Safari/605.1.15`).
    pub application_name: String,
    /// `WKWebsiteDataStore.isPersistent` of the view's store: on disk (the `default`
    /// profile with site data kept, WV-0059) or in memory.
    pub persistent_store: bool,
    /// `WKHTTPCookieStore`'s cookie policy for the view's store: whether it takes cookies
    /// at all (`WKCookiePolicyAllow`). `None` until WebKit answered, or on a WebKit
    /// without `getCookiePolicy:` (before macOS 14).
    pub cookies_allowed: Option<bool>,
}

/// The application name of edom's user agent for Safari version `safari` (as Safari's
/// `CFBundleShortVersionString` says it), so that pages tell edom from Safari by no more
/// than WebKit itself tells (spec/web/browser-security.md#R34): `Version/<version>
/// Safari/605.1.15`, WebKit's frozen build number. A version that is not digits and dots
/// (at most 16 characters), or none, gives `18.0`.
pub fn user_agent_application(safari: Option<&str>) -> String {
    let version = safari
        .map(str::trim)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 16
                && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && v.bytes().next().is_some_and(|b| b.is_ascii_digit())
        })
        .unwrap_or("18.0");
    format!("Version/{version} Safari/605.1.15")
}

#[cfg(test)]
mod user_agent_tests {
    use super::user_agent_application;

    // spec: web/browser-security#R34
    #[test]
    fn the_user_agent_follows_the_systems_safari() {
        assert_eq!(
            user_agent_application(Some("26.1")),
            "Version/26.1 Safari/605.1.15"
        );
        assert_eq!(
            user_agent_application(Some("18.6.2")),
            "Version/18.6.2 Safari/605.1.15"
        );
        assert_eq!(user_agent_application(None), "Version/18.0 Safari/605.1.15");
        assert_eq!(
            user_agent_application(Some("18) Evil/1")),
            "Version/18.0 Safari/605.1.15"
        );
    }
}

/// What a profile's store holds for one site (a `WKWebsiteDataRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteData {
    /// The record's display name: the site's registrable domain, as WebKit groups it.
    pub site: String,
    /// The kinds of data, without WebKit's `WKWebsiteDataType` prefix (`Cookies`,
    /// `LocalStorage`, `DiskCache`, ...), sorted.
    pub kinds: Vec<String>,
}

/// Whether the record WebKit names `record` (a registrable domain such as `example.com`)
/// is the data of `wanted`: that domain, or a host under it (`www.example.com`). A leading
/// dot of `wanted` is ignored.
pub fn site_matches(record: &str, wanted: &str) -> bool {
    let record = record.trim_start_matches('.').to_ascii_lowercase();
    let wanted = wanted.trim_start_matches('.').to_ascii_lowercase();
    !record.is_empty()
        && (wanted == record
            || wanted
                .strip_suffix(record.as_str())
                .is_some_and(|rest| rest.ends_with('.')))
}

/// What taking the injected script's messages has cost the main thread: each message is
/// copied out of WebKit's string where it arrives, and that is all that is done with it
/// there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MessageCost {
    pub messages: u64,
    pub bytes: u64,
    /// The largest message, in bytes.
    pub largest: usize,
    pub total: std::time::Duration,
    /// The longest single copy.
    pub longest: std::time::Duration,
    /// Messages dropped because they came from another frame or world than edom's script
    /// in the main frame (spec/web/browser-security.md#R4).
    pub refused: u64,
}

/// A key press as AppKit reports it, before any view has seen it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Key {
    /// What the key produces with Shift applied and no other modifier
    /// (`charactersIgnoringModifiers`).
    pub characters: String,
    /// The virtual key code (`kVK_*`).
    pub key_code: u16,
    pub control: bool,
    pub option: bool,
    pub command: bool,
    pub shift: bool,
}

/// Who gets a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTarget {
    /// The window's own view (the editor).
    Host,
    /// The window's own view, without taking the keyboard focus from the web view that
    /// has it: the key press (and its release) is handed to the window's view, and the
    /// page keeps its focus, so what it shows for a focused field stays open (WV-0062).
    HostKeepingFocus,
    /// The page in this web view.
    View(ViewId),
}

/// How web views are set up.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Config {
    /// Source of the script injected into every main frame at document start, in a
    /// content world of its own. It posts strings with
    /// `window.webkit.messageHandlers.edom.postMessage(text)`.
    pub user_script: String,
    /// Let Safari's Web Inspector attach to the views (`isInspectable`). Off unless a
    /// debugging run asks (`--web-inspectable`, P-05).
    pub inspectable: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_site_is_its_domain_and_the_hosts_under_it() {
        use super::site_matches;
        assert!(site_matches("example.com", "example.com"));
        assert!(site_matches("example.com", "www.example.com"));
        assert!(site_matches("example.com", ".Example.COM"));
        assert!(!site_matches("example.com", "badexample.com"));
        assert!(!site_matches("example.com", "example.org"));
        assert!(!site_matches("", "example.com"));
        assert!(site_matches("127.0.0.1", "127.0.0.1"));
    }
}
