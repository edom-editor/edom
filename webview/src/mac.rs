//! The Objective-C glue: every `unsafe` block of the crate is in this file.
//!
//! Why the blocks are sound, in general, so that each one only says what is particular to
//! it:
//!
//! - **Main thread.** AppKit and WebKit objects may only be used on the main thread.
//!   [`WebViews::new`] needs a [`MainThreadMarker`], which exists only there, and
//!   `WebViews` holds `Retained` AppKit objects and an `Rc`, so it is neither `Send` nor
//!   `Sync`: every method runs on the main thread. The delegate class is declared
//!   `MainThreadOnly`, and WebKit calls delegates, message handlers, completion handlers
//!   and event monitors on the main thread.
//! - **Generated bindings.** Most calls are methods of `objc2-app-kit`, `objc2-web-kit` and
//!   `objc2-foundation` that are `unsafe` only because the bindings are generated without
//!   review. They are called with live, correctly typed objects (`Retained<T>` or `&T`
//!   handed to us by the framework for the duration of the callback) and arguments in the
//!   ranges the headers document.
//! - **The Keychain is the exception.** [`Keychain`] is used from any thread (the shell
//!   reads the cookie key on a thread of its own, since a Keychain prompt blocks the
//!   caller). The Security framework's item functions are thread-safe, and it touches no
//!   AppKit or WebKit object: only Foundation dictionaries, strings and data it makes and
//!   drops within the call, inside an autorelease pool of its own.
//! - **No reentrancy into Rust state.** Callbacks only push to a queue behind a `RefCell`
//!   and call the waker. No borrow of the queue is held across a call into AppKit or
//!   WebKit, so a callback that arrives inside one of our calls cannot find it borrowed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    declare_class, extern_protocol, msg_send, msg_send_id, mutability, ClassType, DeclaredClass,
    ProtocolType,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
    NSBackingStoreType, NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSImage, NSMenu, NSMenuItem, NSPasteboard,
    NSPasteboardTypeFileURL, NSPasteboardTypeString, NSPasteboardWriting, NSResponder, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSData, NSDate, NSDictionary, NSError, NSHTTPCookie,
    NSHTTPCookieDomain, NSHTTPCookieExpires, NSHTTPCookieName, NSHTTPCookiePath,
    NSHTTPCookieSameSiteLax, NSHTTPCookieSameSitePolicy, NSHTTPCookieSameSiteStrict,
    NSHTTPCookieSecure, NSHTTPCookieValue, NSHTTPURLResponse, NSNotification, NSPoint, NSRect,
    NSSet, NSSize, NSString, NSURLRequest, NSURLResponse, NSURL, NSUUID,
};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKCookiePolicy, WKDownload,
    WKDownloadDelegate, WKFindConfiguration, WKFindResult, WKFrameInfo, WKHTTPCookieStore,
    WKHTTPCookieStoreObserver, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKNavigationType, WKOpenPanelParameters, WKPermissionDecision,
    WKScriptMessage, WKScriptMessageHandler, WKScriptMessageHandlerWithReply, WKSecurityOrigin,
    WKUIDelegate, WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataRecord, WKWebsiteDataStore, WKWindowFeatures,
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use zeroize::Zeroize;

use crate::jar::{Key as JarKey, KeyOrigin, KeyStore, Obtained};
use crate::{
    site_matches, Answer, Config, Cookie, Event, ExtensionGrants, ExtensionInfo, ExtensionQuestion,
    FoundExtension, Key, KeyTarget, MessageCost, PageState, Phase, Question, SameSite, Settings,
    SiteData, TabAction, ViewId, EXTENSION_POPUP_VIEW,
};

/// The name pages of the script's content world post messages under.
const HANDLER: &str = "edom";
/// The name of the handler the injected script waits on: each message it posts there is
/// answered when the host has something to tell it ([`WebViews::tell`]). An answer is a
/// promise's value, not a script run by WebKit, so it gives the page no user activation
/// (spec/web/browser-security.md#R7).
const WAIT_HANDLER: &str = "edomWait";
/// The most messages kept for a view whose script is not waiting.
const TOLD_MAX: usize = 64;
/// The content world the injected script runs in. A page's own scripts cannot see it, call
/// into it or post to its message handler.
const WORLD: &str = "edom";
/// At most this many entries of the back-forward list are copied on each side of the
/// current one.
/// What the `identifier` of a web view of ours starts with; its id follows.
const TAG: &str = "edom-web-";
const HISTORY_LIMIT: usize = 64;
/// The longest script message copied out, in UTF-16 units: the core's
/// `MIRROR_MAX_MESSAGE` (8 MiB of UTF-8), which no longer message can be within.
const MIRROR_MAX_MESSAGE_UNITS: usize = 8 * 1024 * 1024;
/// What the user agent says after WebKit's own part. Without it the user agent names no
/// browser and some sites serve their fallback pages.
/// The application name of the user agent, after the system's Safari (R34): read once.
fn user_agent_application() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| crate::user_agent_application(safari_version().as_deref()))
}

/// The version of the system's WebKit (`CFBundleVersion` of the bundle
/// `com.apple.WebKit`), for `web-page-info` (spec/web/browser-security.md#R39).
pub fn webkit_version() -> Option<String> {
    let class = AnyClass::get("NSBundle")?;
    // SAFETY: `bundleWithIdentifier:` is a class method of NSBundle taking a string and
    // returning a bundle or nil; `objectForInfoDictionaryKey:` takes a string and returns
    // an object or nil, here an NSString (checked with `isKindOfClass:` before use).
    unsafe {
        let bundle: Option<Retained<NSObject>> = msg_send_id![
            class,
            bundleWithIdentifier: &*NSString::from_str("com.apple.WebKit")
        ];
        let bundle = bundle?;
        let value: Option<Retained<NSObject>> = msg_send_id![
            &bundle,
            objectForInfoDictionaryKey: &*NSString::from_str("CFBundleVersion")
        ];
        let value = value?;
        let is_string: bool = msg_send![&value, isKindOfClass: NSString::class()];
        if !is_string {
            return None;
        }
        let string = &*Retained::as_ptr(&value).cast::<NSString>();
        Some(string.to_string())
    }
}

/// The version of the system's Safari (`CFBundleShortVersionString` of
/// `/Applications/Safari.app`), which is the version of the WebKit edom runs with.
fn safari_version() -> Option<String> {
    let class = AnyClass::get("NSBundle")?;
    // SAFETY: `bundleWithPath:` is a class method of NSBundle taking a string and
    // returning a bundle or nil; `objectForInfoDictionaryKey:` takes a string and returns
    // an object or nil, here an NSString (checked with `isKindOfClass:` before use).
    unsafe {
        let bundle: Option<Retained<NSObject>> = msg_send_id![
            class,
            bundleWithPath: &*NSString::from_str("/Applications/Safari.app")
        ];
        let bundle = bundle?;
        let value: Option<Retained<NSObject>> = msg_send_id![
            &bundle,
            objectForInfoDictionaryKey: &*NSString::from_str("CFBundleShortVersionString")
        ];
        let value = value?;
        let is_string: bool = msg_send![&value, isKindOfClass: NSString::class()];
        if !is_string {
            return None;
        }
        let string = &*Retained::as_ptr(&value).cast::<NSString>();
        Some(string.to_string())
    }
}
/// Run in every frame's own world at document start: notifications are refused (P-01).
/// WebKit offers a page `Notification` but asks an application's views nothing about it,
/// so `requestPermission` would never settle; with this it says no at once. A page can
/// undo it only for itself, and still shows nothing: no view of edom shows notifications.
const REFUSE_NOTIFICATIONS: &str = "(() => { \
    if (typeof Notification === 'undefined') return; \
    try { \
      Object.defineProperty(Notification, 'permission', { get: () => 'denied', configurable: true }); \
      Object.defineProperty(Notification, 'requestPermission', { configurable: true, \
        writable: true, value: function (callback) { \
          if (typeof callback === 'function') setTimeout(() => callback('denied'), 0); \
          return Promise.resolve('denied'); \
        } }); \
    } catch (error) {} \
  })();";

type PolicyBlock = RcBlock<dyn Fn(WKNavigationActionPolicy)>;
type ReplyBlock = RcBlock<dyn Fn(*mut AnyObject, *mut NSString)>;

/// What waits to be told to a view's script, or the script waiting to be told.
#[derive(Default)]
struct Told {
    /// The reply to the script's last wait, not given yet.
    reply: Option<ReplyBlock>,
    /// Messages (each a JSON array) the script was not waiting for.
    queue: std::collections::VecDeque<String>,
}

/// Answer a wait of the script with `messages`, a JSON array of messages.
fn reply_with(reply: &ReplyBlock, messages: &str) {
    let text = NSString::from_str(messages);
    reply.call((
        Retained::as_ptr(&text).cast::<AnyObject>().cast_mut(),
        std::ptr::null_mut(),
    ));
}

/// Whether a script message comes from the main frame and from edom's script world
/// (spec/web/browser-security.md#R4).
fn from_edoms_script(message: &WKScriptMessage) -> bool {
    // SAFETY: Property reads of a live message, its frame and its world.
    unsafe {
        message.frameInfo().isMainFrame()
            && message
                .world()
                .name()
                .is_some_and(|n| n.to_string() == WORLD)
    }
}
/// The ids of the web views WebKit asks for when a page opens a window start here, far
/// above any id a host gives, until the host adopts them ([`WebViews::adopt`]).
const FIRST_POPUP: ViewId = 1 << 48;

/// A completion handler of the UI delegate that WebKit waits on ([`Event::Ask`]).
enum AskBlock {
    Decision(RcBlock<dyn Fn(WKPermissionDecision)>),
    Done(RcBlock<dyn Fn()>),
    Confirm(RcBlock<dyn Fn(Bool)>),
    Text(RcBlock<dyn Fn(*mut NSString)>),
    Files(RcBlock<dyn Fn(*mut NSArray<NSURL>)>),
}

impl AskBlock {
    /// Call the handler with `answer`; `None`, or an answer of another kind, refuses:
    /// a permission denied, Cancel, no text, no file.
    fn answer(self, answer: Option<&Answer>) {
        let yes = matches!(answer, Some(Answer::Yes(true)));
        match self {
            AskBlock::Decision(block) => block.call((if yes {
                WKPermissionDecision::Grant
            } else {
                WKPermissionDecision::Deny
            },)),
            AskBlock::Done(block) => block.call(()),
            AskBlock::Confirm(block) => block.call((Bool::new(yes),)),
            AskBlock::Text(block) => match answer {
                Some(Answer::Text(Some(text))) => {
                    let text = NSString::from_str(text);
                    // `text` retains the string for the call; WebKit copies it.
                    block.call((Retained::as_ptr(&text).cast_mut(),));
                }
                _ => block.call((std::ptr::null_mut(),)),
            },
            AskBlock::Files(block) => match answer {
                Some(Answer::Files(paths)) if !paths.is_empty() => {
                    let urls: Vec<Retained<NSURL>> = paths
                        .iter()
                        // SAFETY: A generated constructor with a live string.
                        .map(|path| unsafe {
                            NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
                        })
                        .collect();
                    let urls = NSArray::from_vec(urls);
                    block.call((Retained::as_ptr(&urls).cast_mut(),));
                }
                _ => block.call((std::ptr::null_mut(),)),
            },
        }
    }
}

/// A web view WebKit was given for a window a page opened, not yet among the views.
struct NewPopup {
    view: ViewId,
    opener: ViewId,
    web_view: Retained<WKWebView>,
    delegate: Retained<Delegate>,
}
type KeyFilter = Box<dyn Fn(&Key, Option<ViewId>) -> KeyTarget>;

/// What callbacks share with [`WebViews`].
struct Shared {
    events: RefCell<Vec<Event>>,
    wake: Box<dyn Fn()>,
    /// Decision handlers WebKit waits on, by request number, with the view that asked.
    policies: RefCell<HashMap<u64, (ViewId, PolicyBlock)>>,
    /// What is to be told to each view's script ([`WebViews::tell`]).
    told: RefCell<HashMap<ViewId, Told>>,
    /// Whether private pages' views are made with Lockdown Mode
    /// ([`WebViews::set_private_lockdown`]).
    private_lockdown: Cell<bool>,
    /// Whether the views made from now on let a page fill the screen
    /// ([`WebViews::set_fullscreen`]).
    fullscreen: Cell<bool>,
    /// When the window server last sent a left mouse-down with Command over each view
    /// (spec/web/browser-security.md#R33).
    command_clicks: RefCell<HashMap<ViewId, std::time::Instant>>,
    next_request: Cell<u64>,
    cost: Cell<MessageCost>,
    /// Rule lists WebKit has answered about, for [`WebViews::take_events`] to attach.
    rules_arrived: RefCell<Vec<RuleArrival>>,
    /// Certificates the owner pinned, by profile and host: the SHA-256 of the server's own
    /// certificate, hex (SEC-0076).
    cert_pins: RefCell<HashMap<(String, String), String>>,
    /// The server certificate last presented by each local host, its SHA-256 and subject,
    /// for the question after a failed navigation.
    certs_seen: RefCell<HashMap<String, (String, String)>>,
    /// The local network rule list once WebKit has it ([`crate::guard`]).
    /// `Some(None)`: WebKit refused it.
    guard_arrived: RefCell<Option<Option<Retained<WKContentRuleList>>>>,
    /// Questions of the UI delegate WebKit waits on, by request number (numbered with
    /// the navigation policies), with the view that asked.
    asks: RefCell<HashMap<u64, (ViewId, AskBlock)>>,
    /// Web views made for windows pages opened, for [`WebViews::take_events`] to put in
    /// the window, and the id the next one gets.
    popups: RefCell<Vec<NewPopup>>,
    next_popup: Cell<ViewId>,
    /// What every view is set up with ([`Config`]), for the views made in a callback.
    user_script: String,
    inspectable: bool,
    /// What the web extension classes share ([`WebViews::enable_extensions`]).
    ext: ExtShared,
    /// What the PDF views and the PDF downloads share (WV-0054).
    pdf: PdfShared,
    /// Views whose next PDF is downloaded instead of shown ([`WebViews::set_capture_pdf`]).
    capture_pdf: RefCell<std::collections::HashSet<ViewId>>,
    /// Downloads under way.
    downloads: RefCell<Vec<Download>>,
}

/// A download under way: WebKit's object, the view it is for, and what is known of it.
struct Download {
    download: Retained<WKDownload>,
    view: ViewId,
    url: Option<String>,
    mime: Option<String>,
    name: String,
    path: Option<PathBuf>,
    /// The page the download came from, for where-froms; `None` for a private page's
    /// (spec/web/browser-security.md#R23).
    page: Option<String>,
    /// The page's URL when the download began, a private page's too: what the question
    /// where to save it names (R79). Kept in memory only.
    started_on: Option<String>,
}

/// A directory of its own for a download, under `edom-downloads` in the temporary
/// directory, and the file `name` in it.
fn download_path(name: &str) -> Option<PathBuf> {
    download_path_in(&std::env::temp_dir(), name)
}

/// [`download_path`] under `base` in place of the temporary directory.
fn download_path_in(base: &Path, name: &str) -> Option<PathBuf> {
    let clean: String = name
        .chars()
        .filter(|c| !crate::pdf::hides_text(*c))
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '\0') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    let clean = if clean.is_empty() { "download" } else { clean };
    // At most 240 bytes, which every file system edom writes to takes (a name of 200
    // characters can be 800 bytes), cut at a character.
    let mut cut = String::new();
    for c in clean.chars().take(200) {
        if cut.len() + c.len_utf8() > 240 {
            break;
        }
        cut.push(c);
    }
    // Directories only the owner reads, and the shared one never a link: a temporary
    // directory others can write to is not followed elsewhere (R71).
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let shared = base.join("edom-downloads");
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    if let Err(error) = builder.create(&shared) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return None;
        }
    }
    let meta = std::fs::symlink_metadata(&shared).ok()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        // One of an older build, or another's: made private, or refused.
        if !meta.is_dir() {
            return None;
        }
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o700)).ok()?;
    }
    let unique = NSUUID::UUID().UUIDString().to_string();
    let dir = shared.join(unique);
    builder.create(&dir).ok()?;
    Some(dir.join(cut))
}

impl Shared {
    fn push(&self, event: Event) {
        self.events.borrow_mut().push(event);
        (self.wake)();
    }
}

struct DelegateIvars {
    /// The view's id: a popup's changes once, when the host adopts it.
    view: Cell<ViewId>,
    shared: Rc<Shared>,
    /// What the view's profile runs before the injected script ([`WebViews::create`]);
    /// a window the page opens gets the same.
    prelude: String,
    /// The view's profile: whose certificate pins apply.
    profile: String,
}

/// Core Graphics' opaque colour, as the runtime encodes it.
#[repr(C)]
struct CGColor {
    _private: [u8; 0],
}

// SAFETY: The encoding `CGColorRef` has in Objective-C method signatures.
unsafe impl objc2::RefEncode for CGColor {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("CGColor", &[]));
}

declare_class!(
    /// The view a web view or PDF view is cut off at, with holes where the host draws. It
    /// keeps the holes and the size they were made for, in points from its top-left corner.
    struct ClipView;

    // SAFETY: `NSView` may be subclassed; the class is only used on the main thread, as
    // its superclass; it does not implement `Drop`.
    unsafe impl ClassType for ClipView {
        #[inherits(NSResponder, NSObject)]
        type Super = NSView;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomClipView";
    }

    impl DeclaredClass for ClipView {
        type Ivars = RefCell<(Vec<[f64; 4]>, [f64; 2])>;
    }

    unsafe impl ClipView {
        /// A click in a hole is for the view below: the host's.
        #[method_id(hitTest:)]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            // SAFETY: Property reads and a conversion between live views on the main
            // thread; `hitTest:` takes a point in the superview's coordinates.
            let (at, height, flipped) = unsafe {
                let parent = self.superview();
                (
                    self.convertPoint_fromView(point, parent.as_deref()),
                    self.bounds().size.height,
                    self.isFlipped(),
                )
            };
            let y = if flipped { at.y } else { height - at.y };
            let in_hole = self
                .ivars()
                .borrow()
                .0
                .iter()
                .any(|h| at.x >= h[0] && at.x < h[0] + h[2] && y >= h[1] && y < h[1] + h[3]);
            if in_hole {
                None
            } else {
                // SAFETY: The superclass's method, with the argument it was called with.
                unsafe { msg_send_id![super(self), hitTest: point] }
            }
        }
    }
);

impl ClipView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<ClipView> {
        let this = mtm.alloc::<ClipView>().set_ivars(RefCell::default());
        // SAFETY: `initWithFrame:` is NSView's designated initializer.
        unsafe { msg_send_id![super(this), initWithFrame: frame] }
    }

    /// Show nothing of the view in `holes`, which are in the points `clip`, this view's
    /// place, is in.
    fn set_holes(&self, clip: [f64; 4], holes: &[[f64; 4]]) {
        let size = [clip[2].max(1.0), clip[3].max(1.0)];
        let holes: Vec<[f64; 4]> = holes
            .iter()
            .map(|h| [h[0] - clip[0], h[1] - clip[1], h[2], h[3]])
            .filter(|h| h[0] < size[0] && h[1] < size[1] && h[0] + h[2] > 0.0 && h[1] + h[3] > 0.0)
            .collect();
        {
            let mut now = self.ivars().borrow_mut();
            // Without holes there is no mask, whatever the size.
            if now.0 == holes && (holes.is_empty() || now.1 == size) {
                return;
            }
            *now = (holes.clone(), size);
        }
        let rect = |[x, y, w, h]: [f64; 4]| {
            let y = if self.isFlipped() { y } else { size[1] - y - h };
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
        };
        // SAFETY: Documented methods of CALayer, CATransaction and NSColor on the main
        // thread with live arguments; `layer` is nil until the view has one. A mask shows
        // its layer where the mask's sublayers are opaque. The colour lives as long as the
        // autoreleased NSColor, and the layer retains it. Without the transaction Core
        // Animation would fade the change in.
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send_id![self, layer];
            let Some(layer) = layer else {
                return;
            };
            let transaction = objc2::class!(CATransaction);
            let _: () = msg_send![transaction, begin];
            let _: () = msg_send![transaction, setDisableActions: true];
            if holes.is_empty() {
                let _: () = msg_send![&*layer, setMask: std::ptr::null::<AnyObject>()];
            } else {
                let mask: Retained<AnyObject> = msg_send_id![objc2::class!(CALayer), layer];
                let _: () = msg_send![&*mask, setFrame: rect([0.0, 0.0, size[0], size[1]])];
                let black: Retained<AnyObject> = msg_send_id![objc2::class!(NSColor), blackColor];
                let color: *const CGColor = msg_send![&*black, CGColor];
                for part in crate::holes::around(size, &holes) {
                    let shown: Retained<AnyObject> = msg_send_id![objc2::class!(CALayer), layer];
                    let _: () = msg_send![&*shown, setFrame: rect(part)];
                    let _: () = msg_send![&*shown, setBackgroundColor: color];
                    let _: () = msg_send![&*mask, addSublayer: &*shown];
                }
                let _: () = msg_send![&*layer, setMask: &*mask];
            }
            let _: () = msg_send![transaction, commit];
        }
    }
}

declare_class!(
    /// Navigation delegate, UI delegate and script message handler of one web view.
    struct Delegate;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`); it does not implement `Drop`.
    unsafe impl ClassType for Delegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomWebViewDelegate";
    }

    impl DeclaredClass for Delegate {
        type Ivars = DelegateIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: The method signatures are those of the protocol as `objc2-web-kit`
    // declares them (checked against the generated trait).
    unsafe impl WKNavigationDelegate for Delegate {
        #[method(webView:decidePolicyForNavigationAction:decisionHandler:)]
        fn decide_policy(
            &self,
            _web_view: &WKWebView,
            action: &WKNavigationAction,
            handler: &block2::Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: `action` is live for the call; these are plain property reads.
            let (url, target) = unsafe { (action.request().URL(), action.targetFrame()) };
            let url = url.and_then(|url| url_string(&url)).unwrap_or_default();
            // SAFETY: A property read of a live frame-info object.
            let main_frame = target.as_ref().is_none_or(|frame| unsafe { frame.isMainFrame() });
            // A link clicked with Command opens in a buffer of its own (Command-Shift shows
            // it), as a browser opens it in a tab.
            // SAFETY: `action` is live for the call; plain property reads.
            let (kind, flags) = unsafe { (action.navigationType(), action.modifierFlags()) };
            // Only after a real Command-click on this view in the last second: a script's
            // click with `metaKey` is a plain navigation (R33).
            let clicked = self
                .ivars()
                .shared
                .command_clicks
                .borrow_mut()
                .remove(&self.ivars().view.get())
                .is_some_and(|at| at.elapsed() <= std::time::Duration::from_secs(1));
            let new_buffer = (kind == WKNavigationType::LinkActivated
                && clicked
                && flags.contains(NSEventModifierFlags::NSEventModifierFlagCommand))
            .then(|| crate::NewBuffer {
                show: flags.contains(NSEventModifierFlags::NSEventModifierFlagShift),
            });
            // SAFETY: Property reads of a live action's request.
            let method = unsafe { action.request().HTTPMethod() }
                .map_or_else(|| "GET".to_owned(), |m| m.to_string());
            let shared = &self.ivars().shared;
            let request = shared.next_request.get();
            shared.next_request.set(request + 1);
            // WebKit allows the handler to be called later, exactly once; the copy keeps
            // it alive until `WebViews::decide` or `WebViews::destroy` calls it.
            shared
                .policies
                .borrow_mut()
                .insert(request, (self.ivars().view.get(), handler.copy()));
            shared.push(Event::Policy {
                view: self.ivars().view.get(),
                request,
                url,
                main_frame,
                new_window: target.is_none(),
                new_buffer,
                method,
            });
        }

        #[method(webView:didStartProvisionalNavigation:)]
        fn did_start(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.state(web_view, Phase::Started);
        }

        #[method(webView:didReceiveServerRedirectForProvisionalNavigation:)]
        fn did_redirect(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.state(web_view, Phase::Started);
        }

        #[method(webView:didCommitNavigation:)]
        fn did_commit(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.state(web_view, Phase::Committed);
        }

        #[method(webView:didFinishNavigation:)]
        fn did_finish(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.state(web_view, Phase::Finished);
        }

        #[method(webView:didFailProvisionalNavigation:withError:)]
        fn did_fail_provisional(
            &self,
            web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(web_view, error);
        }

        #[method(webView:didFailNavigation:withError:)]
        fn did_fail(
            &self,
            web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(web_view, error);
        }

        #[method(webView:decidePolicyForNavigationResponse:decisionHandler:)]
        fn decide_response(
            &self,
            _web_view: &WKWebView,
            response: &WKNavigationResponse,
            handler: &block2::Block<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            let policy = self.response_policy(response);
            handler.call((policy,));
        }

        #[method(webView:navigationResponse:didBecomeDownload:)]
        fn became_download(
            &self,
            _web_view: &WKWebView,
            response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            self.download_started(response, download);
        }

        #[method(webViewWebContentProcessDidTerminate:)]
        fn did_terminate(&self, _web_view: &WKWebView) {
            self.ivars().shared.push(Event::Terminated {
                view: self.ivars().view.get(),
            });
        }
    }

    // SAFETY: `observeValueForKeyPath:ofObject:change:context:` is NSObject's key-value
    // observing callback, with this signature (`NSKeyValueObserving.h`).
    // `webView:didReceiveAuthenticationChallenge:completionHandler:` is the navigation
    // delegate's (`WKNavigationDelegate.h`): an `NSURLAuthenticationChallenge` and a block
    // taking an `NSURLSessionAuthChallengeDisposition` (`NSInteger`) and an
    // `NSURLCredential` or nil; declared here with plain objects so that no more of
    // Foundation's bindings are needed.
    unsafe impl Delegate {
        #[method(webView:didReceiveAuthenticationChallenge:completionHandler:)]
        fn authentication_challenge(
            &self,
            _web_view: &WKWebView,
            challenge: &AnyObject,
            handler: &block2::Block<dyn Fn(isize, *mut AnyObject)>,
        ) {
            self.challenged(challenge, handler);
        }

        #[method(observeValueForKeyPath:ofObject:change:context:)]
        fn observe_value(
            &self,
            key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&AnyObject>,
            _context: *mut std::ffi::c_void,
        ) {
            if let (Some(key_path), Some(object)) = (key_path, object) {
                self.observed(&key_path.to_string(), object);
            }
        }
    }

    // SAFETY: The method signatures are those of the protocol as `objc2-web-kit` declares
    // them (checked against the generated trait). Every completion handler is copied and
    // kept until `WebViews::answer` or `WebViews::destroy` calls it, exactly once, as
    // WebKit requires (it raises if a handler is released uncalled).
    unsafe impl WKUIDelegate for Delegate {
        #[method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:)]
        fn create_web_view(
            &self,
            _web_view: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            self.popup(configuration, action)
        }

        #[method(webViewDidClose:)]
        fn did_close(&self, _web_view: &WKWebView) {
            self.ivars().shared.push(Event::Closed {
                view: self.ivars().view.get(),
            });
        }

        #[method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:)]
        fn alert(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            handler: &block2::Block<dyn Fn()>,
        ) {
            let question = Question::Alert(message.to_string());
            self.ask_from(frame, question, AskBlock::Done(handler.copy()));
        }

        #[method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:)]
        fn confirm(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            handler: &block2::Block<dyn Fn(Bool)>,
        ) {
            let question = Question::Confirm(message.to_string());
            self.ask_from(frame, question, AskBlock::Confirm(handler.copy()));
        }

        #[method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:)]
        fn text_input(
            &self,
            _web_view: &WKWebView,
            prompt: &NSString,
            default_text: Option<&NSString>,
            frame: &WKFrameInfo,
            handler: &block2::Block<dyn Fn(*mut NSString)>,
        ) {
            let question = Question::Prompt {
                text: prompt.to_string(),
                default: default_text.map(|text| text.to_string()).unwrap_or_default(),
            };
            self.ask_from(frame, question, AskBlock::Text(handler.copy()));
        }

        #[method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:)]
        fn media(
            &self,
            _web_view: &WKWebView,
            origin: &WKSecurityOrigin,
            frame: &WKFrameInfo,
            kind: WKMediaCaptureType,
            handler: &block2::Block<dyn Fn(WKPermissionDecision)>,
        ) {
            let question = Question::Media {
                camera: kind != WKMediaCaptureType::Microphone,
                microphone: kind != WKMediaCaptureType::Camera,
            };
            // SAFETY: A property read of a live frame-info object.
            let main_frame = unsafe { frame.isMainFrame() };
            let block = AskBlock::Decision(handler.copy());
            self.ask(origin_string(origin), main_frame, question, block);
        }

        #[method(webView:requestDeviceOrientationAndMotionPermissionForOrigin:initiatedByFrame:decisionHandler:)]
        fn motion(
            &self,
            _web_view: &WKWebView,
            origin: &WKSecurityOrigin,
            frame: &WKFrameInfo,
            handler: &block2::Block<dyn Fn(WKPermissionDecision)>,
        ) {
            // SAFETY: A property read of a live frame-info object.
            let main_frame = unsafe { frame.isMainFrame() };
            let block = AskBlock::Decision(handler.copy());
            self.ask(origin_string(origin), main_frame, Question::Motion, block);
        }

        #[method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:)]
        fn open_panel(
            &self,
            _web_view: &WKWebView,
            parameters: &WKOpenPanelParameters,
            frame: &WKFrameInfo,
            handler: &block2::Block<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            // SAFETY: Property reads of a live parameters object.
            let (multiple, directories) =
                unsafe { (parameters.allowsMultipleSelection(), parameters.allowsDirectories()) };
            let question = Question::Files {
                multiple,
                directories,
            };
            self.ask_from(frame, question, AskBlock::Files(handler.copy()));
        }
    }

    // SAFETY: The method signatures are those of the protocol as `objc2-web-kit` declares
    // them (checked against the generated trait). The destination handler is called once,
    // before the method returns.
    unsafe impl WKDownloadDelegate for Delegate {
        #[method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:)]
        fn download_destination(
            &self,
            download: &WKDownload,
            _response: &NSURLResponse,
            suggested: &NSString,
            handler: &block2::Block<dyn Fn(*mut NSURL)>,
        ) {
            let path = self.download_destination_for(download, &suggested.to_string());
            match path {
                Some(path) => {
                    let path = NSString::from_str(&path.to_string_lossy());
                    // SAFETY: A generated constructor with a live string.
                    let url = unsafe { NSURL::fileURLWithPath(&path) };
                    // `url` retains the URL for the call; WebKit copies it.
                    handler.call((Retained::as_ptr(&url).cast_mut(),));
                }
                // No place for it: nil cancels the download, which then fails.
                None => handler.call((std::ptr::null_mut(),)),
            }
        }

        #[method(downloadDidFinish:)]
        fn download_finished(&self, download: &WKDownload) {
            self.download_ended(download, None);
        }

        #[method(download:didFailWithError:resumeData:)]
        fn download_failed(
            &self,
            download: &WKDownload,
            error: &NSError,
            _resume_data: Option<&NSData>,
        ) {
            let message = error.localizedDescription().to_string();
            self.download_ended(download, Some(message));
        }
    }

    // SAFETY: The method signature is the protocol's.
    unsafe impl WKScriptMessageHandler for Delegate {
        #[method(userContentController:didReceiveScriptMessage:)]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // Only edom's script in the main frame speaks for the page's mirror (R4).
            if !from_edoms_script(message) {
                let shared = &self.ivars().shared;
                let mut cost = shared.cost.get();
                cost.refused += 1;
                shared.cost.set(cost);
                return;
            }
            // SAFETY: `message` is live for the call; `body` is a property read.
            let body = unsafe { message.body() };
            // SAFETY: `isKindOfClass:` takes a class and returns a BOOL, for any object.
            let is_string: bool = unsafe { msg_send![&*body, isKindOfClass: NSString::class()] };
            if !is_string {
                return;
            }
            // SAFETY: The object was just checked to be an `NSString` (or a subclass), so
            // the pointer is a valid `&NSString` for as long as `body` retains it. Its
            // characters are copied out before `body` is dropped.
            let started = std::time::Instant::now();
            let string = unsafe { &*Retained::as_ptr(&body).cast::<NSString>() };
            // Each UTF-16 unit is at least a byte of UTF-8: a message longer than the
            // core's bound in units is one it would drop, so it is not copied out on the
            // main thread. An empty message stands for it, which the core counts as one it
            // dropped and asks for a snapshot again (spec/web/browser.md#R182).
            if string.length() > MIRROR_MAX_MESSAGE_UNITS {
                self.ivars().shared.push(Event::Message {
                    view: self.ivars().view.get(),
                    body: String::new(),
                });
                return;
            }
            let text = string.to_string();
            let took = started.elapsed();
            let shared = &self.ivars().shared;
            let mut cost = shared.cost.get();
            cost.messages += 1;
            cost.bytes += text.len() as u64;
            cost.largest = cost.largest.max(text.len());
            cost.total += took;
            cost.longest = cost.longest.max(took);
            shared.cost.set(cost);
            self.ivars().shared.push(Event::Message {
                view: self.ivars().view.get(),
                body: text,
            });
        }
    }

    // SAFETY: The method signature is the protocol's, as `objc2-web-kit` declares it.
    unsafe impl WKScriptMessageHandlerWithReply for Delegate {
        #[method(userContentController:didReceiveScriptMessage:replyHandler:)]
        fn did_receive_waiting(
            &self,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
            reply: &block2::Block<dyn Fn(*mut AnyObject, *mut NSString)>,
        ) {
            if !from_edoms_script(message) {
                reply_with(&reply.copy(), "[]");
                return;
            }
            let view = self.ivars().view.get();
            let mut told = self.ivars().shared.told.borrow_mut();
            let entry = told.entry(view).or_default();
            // A wait of an earlier document (or a second one) is answered with nothing:
            // WebKit wants every reply given.
            if let Some(old) = entry.reply.take() {
                reply_with(&old, "[]");
            }
            if entry.queue.is_empty() {
                entry.reply = Some(reply.copy());
            } else {
                let messages: Vec<String> = entry.queue.drain(..).collect();
                reply_with(&reply.copy(), &format!("[{}]", messages.join(",")));
            }
        }
    }
);

impl Delegate {
    /// Show a response, or download it: a main frame's response WebKit cannot show or one
    /// sent as an attachment, and a PDF while the view captures PDFs.
    fn response_policy(&self, navigation: &WKNavigationResponse) -> WKNavigationResponsePolicy {
        // SAFETY: Property reads of a live navigation response and its URL response.
        let (main_frame, can_show, response) = unsafe {
            (
                navigation.isForMainFrame(),
                navigation.canShowMIMEType(),
                navigation.response(),
            )
        };
        // SAFETY: A property read of a live URL response.
        let mime = unsafe { response.MIMEType() }
            .map(|m| m.to_string().to_ascii_lowercase())
            .unwrap_or_default();
        let pdf = matches!(mime.as_str(), "application/pdf" | "application/x-pdf");
        let capturing = self
            .ivars()
            .shared
            .capture_pdf
            .borrow()
            .contains(&self.ivars().view.get());
        // A PDF the main frame goes to is shown by WebKit's own viewer, in WebKit's
        // sandbox: edom's PDF view has it only when the owner asks (`web-pdf-open`,
        // [`WebViews::open_pdf`], spec/web/browser-security.md#R22).
        let choice = crate::pdf::response_choice(
            main_frame,
            can_show,
            is_attachment(&response),
            pdf,
            capturing,
        );
        if choice == crate::pdf::ResponseChoice::Download {
            WKNavigationResponsePolicy::Download
        } else {
            WKNavigationResponsePolicy::Allow
        }
    }

    /// A response became a download: this delegate is its delegate too.
    fn download_started(&self, navigation: &WKNavigationResponse, download: &WKDownload) {
        // SAFETY: Property reads of a live navigation response and its URL response.
        let response = unsafe { navigation.response() };
        // SAFETY: Property reads of a live URL response.
        let (url, mime, name) = unsafe {
            (
                response.URL().and_then(|url| url_string(&url)),
                response.MIMEType().map(|m| m.to_string()),
                response.suggestedFilename().map(|n| n.to_string()),
            )
        };
        let view = self.ivars().view.get();
        let shared = &self.ivars().shared;
        if mime.as_deref().is_some_and(crate::pdf::is_pdf_type) {
            // One PDF per arming, of either type (R97).
            shared.capture_pdf.borrow_mut().remove(&view);
        }
        // The page it came from, unless the page is private: its downloads say nothing of
        // where they came from (R23).
        let private = self.ivars().profile == "private";
        let web_view = MainThreadMarker::new()
            // SAFETY: A property read of a live download, on the main thread.
            .and_then(|mtm| unsafe { download.webView(mtm) });
        // SAFETY: A property read of a live web view.
        let started_on = web_view
            .and_then(|web_view| unsafe { web_view.URL() })
            .and_then(|u| url_string(&u));
        let page = started_on.clone().filter(|_| !private);
        // SAFETY: WebKit keeps the delegate weakly; this one lives as long as its view,
        // and a download whose delegate is gone is cancelled.
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(self))) };
        shared.downloads.borrow_mut().push(Download {
            download: download.retain(),
            view,
            url,
            mime,
            name: name.unwrap_or_default(),
            path: None,
            page: page.or_else(|| (!private).then(String::new)),
            started_on,
        });
    }

    /// Where `download` goes: a file of its own in the temporary directory.
    fn download_destination_for(&self, download: &WKDownload, suggested: &str) -> Option<PathBuf> {
        let shared = &self.ivars().shared;
        let mut downloads = shared.downloads.borrow_mut();
        let entry = downloads
            .iter_mut()
            .find(|d| std::ptr::eq(&*d.download, download))?;
        if !suggested.is_empty() {
            entry.name = suggested.to_owned();
        }
        let path = download_path(&entry.name)?;
        entry.path = Some(path.clone());
        Some(path)
    }

    /// `download` finished, or failed with `error`.
    fn download_ended(&self, download: &WKDownload, error: Option<String>) {
        let shared = &self.ivars().shared;
        let ended = {
            let mut downloads = shared.downloads.borrow_mut();
            let at = downloads
                .iter()
                .position(|d| std::ptr::eq(&*d.download, download));
            at.map(|at| downloads.remove(at))
        };
        let Some(ended) = ended else { return };
        let mut error = error;
        if let (None, Some(path)) = (&error, &ended.path) {
            // Before anything can open it (SEC-0087); one that cannot be quarantined is
            // not kept (fail closed, R155).
            if let Err(why) = quarantine(path) {
                edom_protocol::say!("edom: cannot quarantine {}: {why}", path.display());
                error = Some(format!("it could not be quarantined: {why}"));
            } else if let Some(page) = &ended.page {
                let url = ended.url.as_deref().unwrap_or("");
                if let Err(why) = mark_where_from(path, &[url, page]) {
                    eprintln!("edom: cannot say where {} came from: {why}", path.display());
                }
            }
        }
        let event = match (error, ended.path) {
            (None, Some(path)) => Event::Downloaded {
                view: ended.view,
                url: ended.url,
                path,
                mime: ended.mime,
                name: ended.name,
                page: ended.started_on,
            },
            (error, path) => {
                if let Some(path) = path {
                    let _ = std::fs::remove_file(&path);
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::remove_dir(dir);
                    }
                }
                Event::DownloadFailed {
                    view: ended.view,
                    url: ended.url,
                    message: error.unwrap_or_else(|| "it had nowhere to go".to_owned()),
                }
            }
        };
        shared.push(event);
    }

    fn new(
        mtm: MainThreadMarker,
        view: ViewId,
        shared: Rc<Shared>,
        prelude: String,
        profile: String,
    ) -> Retained<Delegate> {
        let this = mtm.alloc::<Delegate>().set_ivars(DelegateIvars {
            view: Cell::new(view),
            shared,
            prelude,
            profile,
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }

    /// Queue `question` from the frame `frame`, with the handler WebKit waits on.
    fn ask_from(&self, frame: &WKFrameInfo, question: Question, block: AskBlock) {
        // SAFETY: Property reads of a live frame-info object.
        let (origin, main_frame) = unsafe { (frame.securityOrigin(), frame.isMainFrame()) };
        self.ask(origin_string(&origin), main_frame, question, block);
    }

    fn ask(&self, origin: String, main_frame: bool, question: Question, block: AskBlock) {
        let shared = &self.ivars().shared;
        let view = self.ivars().view.get();
        let request = shared.next_request.get();
        shared.next_request.set(request + 1);
        shared.asks.borrow_mut().insert(request, (view, block));
        shared.push(Event::Ask {
            view,
            request,
            origin,
            main_frame,
            question,
        });
    }

    /// A page of this view opens a window: make a web view for it with the configuration
    /// WebKit gives (the opener's process and data store, so its profile), with a delegate
    /// and scripts of its own, and hand it to WebKit, which loads the window's page in it
    /// and keeps `window.opener`. [`WebViews::take_events`] puts it in the window. A
    /// script cannot get here without a click or a key press: views are made with
    /// `javaScriptCanOpenWindowsAutomatically` off, and WebKit refuses such a
    /// `window.open` before asking.
    fn popup(
        &self,
        configuration: &WKWebViewConfiguration,
        action: &WKNavigationAction,
    ) -> Option<Retained<WKWebView>> {
        let mtm = MainThreadMarker::new()?;
        let shared = &self.ivars().shared;
        let opener = self.ivars().view.get();
        let view = shared.next_popup.get();
        shared.next_popup.set(view + 1);
        // SAFETY: Property reads of a live navigation action.
        let url = unsafe { action.request().URL() }
            .and_then(|url| url_string(&url))
            .unwrap_or_default();
        let prelude = self.ivars().prelude.clone();
        let delegate = Delegate::new(
            mtm,
            view,
            shared.clone(),
            prelude.clone(),
            self.ivars().profile.clone(),
        );
        configure(mtm, configuration, &delegate, &shared.user_script, &prelude);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
        // SAFETY: A generated initialiser with a live configuration, on the main thread.
        let web_view =
            unsafe { WKWebView::initWithFrame_configuration(mtm.alloc(), frame, configuration) };
        set_up(&web_view, &delegate, view, shared.inspectable);
        shared.popups.borrow_mut().push(NewPopup {
            view,
            opener,
            web_view: web_view.clone(),
            delegate,
        });
        shared.push(Event::Popup { opener, view, url });
        Some(web_view)
    }

    fn state(&self, web_view: &WKWebView, phase: Phase) {
        self.ivars().shared.push(Event::State {
            view: self.ivars().view.get(),
            phase,
            state: page_state(web_view),
        });
        if phase != Phase::Started {
            self.security(web_view);
        }
    }

    /// A server asks something of the view. Only server trust for a local or private host
    /// with a certificate the owner pinned is answered here, by trusting it; everything
    /// else, public hosts always, gets WebKit's default handling, which fails closed
    /// (SEC-0076). The certificate of every local host is noted for the question that
    /// follows a failure.
    fn challenged(
        &self,
        challenge: &AnyObject,
        handler: &block2::Block<dyn Fn(isize, *mut AnyObject)>,
    ) {
        const USE_CREDENTIAL: isize = 0;
        const DEFAULT_HANDLING: isize = 1;
        // SAFETY: `protectionSpace` is a property of a live challenge returning a live
        // `NSURLProtectionSpace`; `authenticationMethod` and `host` are its `NSString`
        // properties, read while the challenge lives.
        let (method, host): (String, String) = unsafe {
            let space: *mut AnyObject = msg_send![challenge, protectionSpace];
            if space.is_null() {
                handler.call((DEFAULT_HANDLING, std::ptr::null_mut()));
                return;
            }
            let method: *mut NSString = msg_send![space, authenticationMethod];
            let host: *mut NSString = msg_send![space, host];
            (
                method.as_ref().map(ToString::to_string).unwrap_or_default(),
                host.as_ref().map(ToString::to_string).unwrap_or_default(),
            )
        };
        if method != "NSURLAuthenticationMethodServerTrust" || !crate::guard::is_local_host(&host) {
            handler.call((DEFAULT_HANDLING, std::ptr::null_mut()));
            return;
        }
        // SAFETY: As above; `serverTrust` is a `SecTrustRef` the protection space owns,
        // valid while the challenge lives.
        let trust: *mut SecTrust = unsafe {
            let space: *mut AnyObject = msg_send![challenge, protectionSpace];
            msg_send![space, serverTrust]
        };
        let Some((fingerprint, subject)) = leaf_certificate(trust) else {
            handler.call((DEFAULT_HANDLING, std::ptr::null_mut()));
            return;
        };
        let host = host.to_ascii_lowercase();
        let shared = &self.ivars().shared;
        shared
            .certs_seen
            .borrow_mut()
            .insert(host.clone(), (fingerprint.clone(), subject));
        let pinned = shared
            .cert_pins
            .borrow()
            .get(&(self.ivars().profile.clone(), host))
            .is_some_and(|pin| *pin == fingerprint);
        if !pinned {
            handler.call((DEFAULT_HANDLING, std::ptr::null_mut()));
            return;
        }
        // SAFETY: `credentialForTrust:` is a class method of `NSURLCredential` taking a live
        // `SecTrustRef` and returning an autoreleased credential, which the handler
        // retains if it keeps it.
        unsafe {
            let credential: *mut AnyObject = msg_send![
                objc2::class!(NSURLCredential),
                credentialForTrust: trust
            ];
            handler.call((USE_CREDENTIAL, credential));
        }
    }

    fn failed(&self, web_view: &WKWebView, error: &NSError) {
        // SAFETY: Property reads of a live error object.
        let (code, domain, message, url) = unsafe {
            (
                error.code(),
                error.domain().to_string(),
                error.localizedDescription().to_string(),
                web_view.URL(),
            )
        };
        // A certificate WebKit does not trust (NSURLErrorServerCertificate*,
        // NSURLErrorSecureConnectionFailed) from a local host: the owner may pin it.
        if domain == "NSURLErrorDomain" && (-1206..=-1200).contains(&code) {
            // SAFETY: `userInfo` is a property of a live error; the failing URL string is
            // an `NSString` under `NSErrorFailingURLStringKey`, or absent.
            let failing: Option<String> = unsafe {
                let info = error.userInfo();
                let key = NSString::from_str("NSErrorFailingURLStringKey");
                let value: *mut AnyObject = msg_send![&*info, objectForKey: &*key];
                value.cast::<NSString>().as_ref().map(ToString::to_string)
            };
            let host = failing
                .as_deref()
                .and_then(|url| url.split_once("://"))
                .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""))
                .map(|authority| authority.rsplit('@').next().unwrap_or(authority))
                .map(|hostport| match hostport.strip_prefix('[') {
                    Some(v6) => v6.split(']').next().unwrap_or(v6).to_owned(),
                    None => hostport.split(':').next().unwrap_or(hostport).to_owned(),
                })
                .map(|host| host.to_ascii_lowercase());
            if let Some(host) = host.filter(|host| crate::guard::is_local_host(host)) {
                let seen = self.ivars().shared.certs_seen.borrow().get(&host).cloned();
                if let Some((fingerprint, subject)) = seen {
                    self.ivars().shared.push(Event::UntrustedCertificate {
                        view: self.ivars().view.get(),
                        host,
                        fingerprint,
                        subject,
                    });
                }
            }
        }
        // A navigation that another one replaced (NSURLErrorCancelled) did not fail.
        if code != -999 {
            self.ivars().shared.push(Event::Failed {
                view: self.ivars().view.get(),
                url: url.and_then(|url| url_string(&url)),
                message,
                code: (domain == "NSURLErrorDomain").then_some(code as i64),
            });
        }
        self.state(web_view, Phase::Changed);
    }
}

/// `scheme://host`, with `:port` when WebKit names one (it says 0 for the scheme's own).
fn origin_string(origin: &WKSecurityOrigin) -> String {
    // SAFETY: Property reads of a live security origin.
    let (scheme, host, port) = unsafe {
        (
            origin.protocol().to_string(),
            origin.host().to_string(),
            origin.port(),
        )
    };
    if port == 0 {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

/// Give `configuration` what every view of edom has: a content controller of its own
/// whose message handler is `delegate`, with the profile's `prelude` and the injected
/// script in the script's world; and the WebKit settings the security plan says out
/// loud (P-05): Safe Browsing's warnings on, and no window opened by a script without a
/// click or a key press.
fn configure(
    mtm: MainThreadMarker,
    configuration: &WKWebViewConfiguration,
    delegate: &Delegate,
    user_script: &str,
    prelude: &str,
) {
    // SAFETY: Generated bindings called with fresh, live objects on the main thread. The
    // configuration is copied by the web view when it is created. The content controller
    // retains the message handler and the user scripts.
    unsafe {
        configuration
            .setApplicationNameForUserAgent(Some(&NSString::from_str(user_agent_application())));
        // WebKit's defaults, said out loud (R1): known hosts over https, and no page
        // covering the window, its mode line included.
        configuration.setUpgradeKnownHostsToHTTPS(true);
        // A private page runs with Lockdown Mode's limits (no JIT, fewer formats and
        // APIs) while `web-private-lockdown` is on (Q10).
        if delegate.ivars().profile == "private" && delegate.ivars().shared.private_lockdown.get() {
            let preferences = configuration.defaultWebpagePreferences();
            let can: bool = msg_send![
                &preferences,
                respondsToSelector: objc2::sel!(setLockdownModeEnabled:)
            ];
            if can {
                preferences.setLockdownModeEnabled(true);
            }
        }
        let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD));
        let controller = WKUserContentController::new();
        controller.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(delegate),
            &world,
            &NSString::from_str(HANDLER),
        );
        controller.addScriptMessageHandlerWithReply_contentWorld_name(
            ProtocolObject::from_ref(delegate),
            &world,
            &NSString::from_str(WAIT_HANDLER),
        );
        for source in [prelude, user_script] {
            if source.is_empty() {
                continue;
            }
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                mtm.alloc(),
                &NSString::from_str(source),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &world,
            );
            controller.addUserScript(&script);
        }
        let refuse = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            mtm.alloc(),
            &NSString::from_str(REFUSE_NOTIFICATIONS),
            WKUserScriptInjectionTime::AtDocumentStart,
            false,
            &WKContentWorld::pageWorld(),
        );
        controller.addUserScript(&refuse);
        configuration.setUserContentController(&controller);
        let preferences = configuration.preferences();
        preferences.setFraudulentWebsiteWarningEnabled(true);
        preferences.setJavaScriptCanOpenWindowsAutomatically(false);
        // See spec/web/browser-security#R102.
        preferences.setElementFullscreenEnabled(delegate.ivars().shared.fullscreen.get());
    }
}

/// What every web view of edom is given once made: its delegates, the trackpad's
/// gestures, its id, and whether Web Inspector may attach.
fn set_up(web_view: &WKWebView, delegate: &Delegate, view: ViewId, inspectable: bool) {
    // SAFETY: Generated bindings on a live view on the main thread. The view holds its
    // delegates weakly; the caller keeps `delegate`. `respondsToSelector:` takes a
    // selector and returns a BOOL.
    unsafe {
        web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(delegate)));
        web_view.setUIDelegate(Some(ProtocolObject::from_ref(delegate)));
        // The trackpad: a two-finger swipe sideways goes back and forward in the view's
        // history, a pinch magnifies and a two-finger double tap zooms to the block under
        // the pointer. The gestures go to the view under the pointer whoever has the
        // keyboard, and each navigation they start is reported through the navigation
        // delegate like any other.
        web_view.setAllowsBackForwardNavigationGestures(true);
        web_view.setAllowsMagnification(true);
        // `isInspectable` exists from macOS 13.3 on; before it, views of an app that is
        // not a development build could not be inspected anyway.
        let can_inspect: bool =
            msg_send![web_view, respondsToSelector: objc2::sel!(setInspectable:)];
        if can_inspect {
            web_view.setInspectable(inspectable);
        }
    }
    set_tag(web_view, view);
}

/// Name `web_view` as view `view` in its `identifier` ([`web_view_tag`]).
fn set_tag(web_view: &WKWebView, view: ViewId) {
    let identifier = NSString::from_str(&format!("{TAG}{view}"));
    // SAFETY: `setIdentifier:` (NSUserInterfaceItemIdentification) takes an NSString.
    let _: () = unsafe { msg_send![web_view, setIdentifier: &*identifier] };
}

/// Whether `response` is HTTP with `Content-Disposition: attachment`.
fn is_attachment(response: &NSURLResponse) -> bool {
    // SAFETY: `isKindOfClass:` takes a class and returns a BOOL, for any object.
    let http: bool = unsafe { msg_send![response, isKindOfClass: NSHTTPURLResponse::class()] };
    if !http {
        return false;
    }
    // SAFETY: The object was just checked to be an `NSHTTPURLResponse` (or a subclass).
    let http = unsafe { &*(response as *const NSURLResponse).cast::<NSHTTPURLResponse>() };
    let name = NSString::from_str("Content-Disposition");
    // SAFETY: A generated method of a live response with a live string.
    let value = unsafe { http.valueForHTTPHeaderField(&name) };
    value.is_some_and(|v| {
        v.to_string()
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("attachment")
    })
}

fn url_string(url: &NSURL) -> Option<String> {
    // SAFETY: A property read of a live URL.
    unsafe { url.absoluteString() }.map(|text| text.to_string())
}

/// What the UI process knows about the page in `web_view`. Reads no state of the page's
/// process.
fn page_state(web_view: &WKWebView) -> PageState {
    // SAFETY: Property reads of a live web view on the main thread. The back-forward list
    // and its items are owned by the view and retained while read.
    unsafe {
        let list = web_view.backForwardList();
        let back = list.backList();
        let forward = list.forwardList();
        let mut history: Vec<String> = Vec::new();
        let skip = back.len().saturating_sub(HISTORY_LIMIT);
        for item in back.iter().skip(skip) {
            history.push(url_string(&item.URL()).unwrap_or_default());
        }
        let index = history.len();
        if let Some(current) = list.currentItem() {
            history.push(url_string(&current.URL()).unwrap_or_default());
        }
        for item in forward.iter().take(HISTORY_LIMIT) {
            history.push(url_string(&item.URL()).unwrap_or_default());
        }
        PageState {
            url: web_view.URL().and_then(|url| url_string(&url)),
            title: web_view
                .title()
                .map(|title| title.to_string())
                .filter(|title| !title.is_empty()),
            loading: web_view.isLoading(),
            index: index.min(history.len().saturating_sub(1)),
            history,
        }
    }
}

struct View {
    /// The web view's superview, a subview of the window's content view: the part of the
    /// web view that is shown. It is the web view's size but while the host shows only
    /// the top of the page (WV-0023).
    clip: Retained<ClipView>,
    web_view: Retained<WKWebView>,
    /// The web view's navigation delegate is a weak reference; this keeps it alive.
    _delegate: Retained<Delegate>,
}

/// A window the views may be put in: the application's first, or one added for another of
/// the host's frames ([`WebViews::add_window`]).
#[derive(Clone)]
struct Host {
    /// The host's name for it; `None` for the first window until the host names it.
    key: Option<u64>,
    window: Retained<NSWindow>,
    /// Its content view: the superview of the views shown in it.
    content: Retained<NSView>,
}

/// The windows views may be in, shared with the event monitors.
type Hosts = Rc<RefCell<Vec<Host>>>;

/// The window of ours an event happened in, and its content view.
fn host_of_event(hosts: &Hosts, number: isize) -> Option<(Retained<NSWindow>, Retained<NSView>)> {
    hosts
        .borrow()
        .iter()
        // SAFETY: A property read of a live window.
        .find(|host| unsafe { host.window.windowNumber() } == number)
        .map(|host| (host.window.clone(), host.content.clone()))
}

/// The web views of the application's windows.
pub struct WebViews {
    mtm: MainThreadMarker,
    /// The first window: where views are made, and where tests post their events.
    window: Retained<NSWindow>,
    /// Every window views may be in, the first included (WIN-0018).
    hosts: Hosts,
    /// The window's content view: the web views' superview, and the view that has the
    /// keyboard when no page does.
    host: Retained<NSView>,
    config: Config,
    views: HashMap<ViewId, View>,
    shared: Rc<Shared>,
    filter: Rc<RefCell<Option<KeyFilter>>>,
    monitor: Option<Retained<AnyObject>>,
    /// The monitor of the mouse's side buttons over web views ([`Event::Navigate`]).
    nav_monitor: Option<Retained<AnyObject>>,
    /// The monitor of left clicks on web and PDF views ([`Event::Pressed`]).
    click_monitor: Option<Retained<AnyObject>>,
    /// The content rule lists of the views.
    rules: Rules,
    /// The data store of each profile, and the profile of each view.
    profiles: Profiles,
    /// Safari web extensions: a controller per profile, a tab per view.
    ext: Extensions,
    /// The PDF views (WV-0054), their colours, and the monitor of clicks on them.
    pdfs: HashMap<ViewId, PdfView>,
    pdf_colours: HashMap<ViewId, crate::PdfColours>,
    pdf_monitor: Option<Retained<AnyObject>>,
    /// The shares under way (WV-0056).
    shares: Shares,
}

impl WebViews {
    /// Web views for the application's first window, as subviews of its content view.
    /// `wake` is called (on the main thread, from inside AppKit's event handling) whenever
    /// an [`Event`] has been queued; it should arrange for [`WebViews::take_events`] to be
    /// called soon and return. `None` off the main thread or before a window exists.
    pub fn new(config: Config, wake: impl Fn() + 'static) -> Option<WebViews> {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        let windows = app.windows();
        let (window, host) = windows
            .iter()
            .find_map(|window| Some((window.retain(), window.contentView()?)))?;
        let (user_script, inspectable) = (config.user_script.clone(), config.inspectable);
        let hosts = Rc::new(RefCell::new(vec![Host {
            key: None,
            window: window.clone(),
            content: host.clone(),
        }]));
        Some(WebViews {
            mtm,
            window,
            hosts,
            host,
            config,
            views: HashMap::new(),
            shared: Rc::new(Shared {
                events: RefCell::default(),
                wake: Box::new(wake),
                policies: RefCell::default(),
                told: RefCell::default(),
                private_lockdown: Cell::new(true),
                fullscreen: Cell::new(true),
                command_clicks: RefCell::default(),
                next_request: Cell::new(1),
                cost: Cell::default(),
                rules_arrived: RefCell::default(),
                guard_arrived: RefCell::default(),
                cert_pins: RefCell::default(),
                certs_seen: RefCell::default(),
                capture_pdf: RefCell::default(),
                downloads: RefCell::default(),
                asks: RefCell::default(),
                popups: RefCell::default(),
                next_popup: Cell::new(FIRST_POPUP),
                user_script,
                inspectable,
                ext: ExtShared::default(),
                pdf: PdfShared::default(),
            }),
            filter: Rc::default(),
            monitor: None,
            nav_monitor: None,
            click_monitor: None,
            rules: Rules::default(),
            profiles: Profiles::default(),
            ext: Extensions::default(),
            pdfs: HashMap::new(),
            pdf_colours: HashMap::new(),
            pdf_monitor: None,
            shares: Shares::default(),
        })
    }

    /// What the views have done since the last call, in order.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.adopt_guard();
        self.adopt_rule_lists();
        self.start_ready_profiles();
        self.install_popups();
        self.keep_opened_extensions();
        self.check_extension_popup();
        self.pdf_take_events();
        self.share_take_ended();
        std::mem::take(&mut *self.shared.events.borrow_mut())
    }

    pub fn contains(&self, view: ViewId) -> bool {
        self.views.contains_key(&view)
    }

    /// Make web view `view`, hidden and empty, with the data store of `profile`. Does
    /// nothing if it exists. It loads nothing before the profile's cookies are in
    /// ([`WebViews::open_profile`]). `prelude` is a script run before the injected one, in
    /// its world: what the profile tells it (empty for nothing).
    pub fn create(&mut self, view: ViewId, profile: &str, prelude: &str) {
        if self.views.contains_key(&view) || self.profile_closed(profile) {
            return;
        }
        let mtm = self.mtm;
        let store = self.profile_store(view, profile);
        let extensions = self.extension_controller(profile);
        let delegate = Delegate::new(
            mtm,
            view,
            self.shared.clone(),
            prelude.to_owned(),
            profile.to_owned(),
        );
        // SAFETY: Generated bindings called with fresh, live objects on the main thread.
        // `setWebExtensionController:` (macOS 15.4, which `extension_controller` checked
        // for) takes a controller; the configuration retains it.
        let web_view = unsafe {
            let configuration = WKWebViewConfiguration::new();
            configuration.setWebsiteDataStore(&store);
            if let Some(controller) = &extensions {
                let _: () = msg_send![&*configuration, setWebExtensionController: &**controller];
            }
            configure(
                mtm,
                &configuration,
                &delegate,
                &self.config.user_script,
                prelude,
            );
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
            WKWebView::initWithFrame_configuration(mtm.alloc(), frame, &configuration)
        };
        set_up(&web_view, &delegate, view, self.config.inspectable);
        self.install(view, web_view, delegate);
    }

    /// Put `web_view`, made and set up, in the window, hidden, as view `view`.
    fn install(
        &mut self,
        view: ViewId,
        web_view: Retained<WKWebView>,
        delegate: Retained<Delegate>,
    ) {
        let mtm = self.mtm;
        // SAFETY: Generated bindings called with live objects on the main thread.
        // `clipsToBounds` is an NSView property from macOS 14 on, taking and returning a
        // BOOL; `respondsToSelector:` takes a selector and returns a BOOL.
        let clip = unsafe {
            // The clip view cuts the web view off at its own bounds. Before macOS 14,
            // views clipped their subviews anyway.
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
            let clip = ClipView::new(mtm, frame);
            clip.setWantsLayer(true);
            let can_clip: bool =
                msg_send![&clip, respondsToSelector: objc2::sel!(setClipsToBounds:)];
            if can_clip {
                let _: () = msg_send![&clip, setClipsToBounds: true];
            }
            clip.setHidden(true);
            web_view.setFrame(frame);
            clip.addSubview(&web_view);
            self.host.addSubview(&clip);
            clip
        };
        observe(&web_view, &delegate);
        self.add_tab(view, &web_view);
        self.views.insert(
            view,
            View {
                clip,
                web_view,
                _delegate: delegate,
            },
        );
        self.attach_rule_lists(view);
    }

    /// Put the web views made for windows pages opened in the window, in their opener's
    /// profile and with its blocking.
    fn install_popups(&mut self) {
        let made: Vec<NewPopup> = std::mem::take(&mut *self.shared.popups.borrow_mut());
        for popup in made {
            if let Some(profile) = self.profiles.of.get(&popup.opener).cloned() {
                self.profiles.of.insert(popup.view, profile);
            }
            if self.rules.exempt.contains(&popup.opener) {
                self.rules.exempt.insert(popup.view);
            }
            self.install(popup.view, popup.web_view, popup.delegate);
        }
    }

    /// Give the view WebKit made for a window ([`Event::Popup`]) the id `to`, which the
    /// host chose. Events not yet taken are renamed; the host renames those it has
    /// taken already. Does nothing if `from` is not a view or `to` is one.
    pub fn adopt(&mut self, from: ViewId, to: ViewId) {
        if self.views.contains_key(&to) {
            return;
        }
        let Some(found) = self.views.remove(&from) else {
            return;
        };
        found._delegate.ivars().view.set(to);
        set_tag(&found.web_view, to);
        self.views.insert(to, found);
        for (owner, _) in self.shared.policies.borrow_mut().values_mut() {
            if *owner == from {
                *owner = to;
            }
        }
        {
            let mut told = self.shared.told.borrow_mut();
            if let Some(entry) = told.remove(&from) {
                told.insert(to, entry);
            }
        }
        for (owner, _) in self.shared.asks.borrow_mut().values_mut() {
            if *owner == from {
                *owner = to;
            }
        }
        if let Some(profile) = self.profiles.of.remove(&from) {
            self.profiles.of.insert(to, profile);
        }
        if self.rules.exempt.remove(&from) {
            self.rules.exempt.insert(to);
        }
        if let Some(tab) = self.ext.tabs.remove(&from) {
            tab.ivars().view.set(to);
            self.ext.tabs.insert(to, tab);
        }
        for event in self.shared.events.borrow_mut().iter_mut() {
            if let Some(view) = event.view_mut().filter(|view| **view == from) {
                *view = to;
            }
        }
    }

    /// The settings of `view` the security plan names (P-05), read back from WebKit.
    pub fn settings(&self, view: ViewId) -> Option<Settings> {
        let found = self.views.get(&view)?;
        // SAFETY: Property reads of a live view and its configuration's preferences;
        // `isInspectable` only where it exists. `respondsToSelector:` takes a selector
        // and returns a BOOL.
        unsafe {
            let configuration = found.web_view.configuration();
            let preferences = configuration.preferences();
            let can_inspect: bool =
                msg_send![&found.web_view, respondsToSelector: objc2::sel!(isInspectable)];
            let page = configuration.defaultWebpagePreferences();
            let can_lockdown: bool =
                msg_send![&page, respondsToSelector: objc2::sel!(isLockdownModeEnabled)];
            let store = configuration.websiteDataStore();
            let cookies_allowed = self
                .profiles
                .of
                .get(&view)
                .and_then(|name| self.profiles.stores.get(name))
                .and_then(|profile| profile.cookies_allowed.get());
            Some(Settings {
                persistent_store: store.isPersistent(),
                cookies_allowed,
                fraud_warnings: preferences.isFraudulentWebsiteWarningEnabled(),
                inspectable: can_inspect && found.web_view.isInspectable(),
                scripts_open_windows: preferences.javaScriptCanOpenWindowsAutomatically(),
                upgrade_known_hosts: configuration.upgradeKnownHostsToHTTPS(),
                element_fullscreen: preferences.isElementFullscreenEnabled(),
                lockdown: can_lockdown && page.isLockdownModeEnabled(),
                application_name: configuration
                    .applicationNameForUserAgent()
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            })
        }
    }

    /// Answer an [`Event::Ask`]. `None` refuses. An unknown request (its view is gone,
    /// or it was answered) does nothing.
    pub fn answer(&mut self, request: u64, answer: Option<&Answer>) {
        let block = self.shared.asks.borrow_mut().remove(&request);
        if let Some((_, block)) = block {
            block.answer(answer);
        }
    }

    /// Remove web view `view` and end its page.
    pub fn destroy(&mut self, view: ViewId) {
        let Some(removed) = self.views.remove(&view) else {
            return;
        };
        self.forget_tab(view);
        self.forget_profile_view(view);
        self.shared.capture_pdf.borrow_mut().remove(&view);
        self.focus(None);
        // Its downloads end with it (their delegate was the view's): what they wrote so
        // far is quarantined and removed, not left in the temporary directory for anything
        // to open without Gatekeeper's question (SEC-0087, SEC-0101).
        let gone: Vec<Download> = {
            let mut downloads = self.shared.downloads.borrow_mut();
            let (gone, kept): (Vec<Download>, Vec<Download>) = std::mem::take(&mut *downloads)
                .into_iter()
                .partition(|d| d.view == view);
            *downloads = kept;
            gone
        };
        for download in gone {
            if let Some(path) = &download.path {
                if path.exists() {
                    if let Err(why) = quarantine(path) {
                        edom_protocol::say!("edom: cannot quarantine {}: {why}", path.display());
                    }
                    let _ = std::fs::remove_file(path);
                }
                if let Some(dir) = path.parent() {
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }
        // WebKit raises an exception if a decision handler is released without having
        // been called.
        let waiting: Vec<PolicyBlock> = {
            let mut policies = self.shared.policies.borrow_mut();
            let requests: Vec<u64> = policies
                .iter()
                .filter(|(_, (owner, _))| *owner == view)
                .map(|(request, _)| *request)
                .collect();
            requests
                .into_iter()
                .filter_map(|request| policies.remove(&request))
                .map(|(_, block)| block)
                .collect()
        };
        for block in waiting {
            block.call((WKNavigationActionPolicy::Cancel,));
        }
        // The same for the UI delegate's questions: each is refused.
        let asked: Vec<AskBlock> = {
            let mut asks = self.shared.asks.borrow_mut();
            let requests: Vec<u64> = asks
                .iter()
                .filter(|(_, (owner, _))| *owner == view)
                .map(|(request, _)| *request)
                .collect();
            requests
                .into_iter()
                .filter_map(|request| asks.remove(&request))
                .map(|(_, block)| block)
                .collect()
        };
        // A wait of the script is answered with nothing, as WebKit wants every reply given.
        if let Some(told) = self.shared.told.borrow_mut().remove(&view) {
            if let Some(reply) = told.reply {
                reply_with(&reply, "[]");
            }
        }
        for block in asked {
            block.answer(None);
        }
        leave_fullscreen(&removed.web_view);
        unobserve(&removed.web_view, &removed._delegate);
        // SAFETY: Generated bindings on a live view. The handler is removed so that the
        // content controller lets go of the delegate.
        unsafe {
            removed.web_view.stopLoading();
            removed.web_view.setNavigationDelegate(None);
            removed.web_view.setUIDelegate(None);
            let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD));
            removed
                .web_view
                .configuration()
                .userContentController()
                .removeScriptMessageHandlerForName_contentWorld(
                    &NSString::from_str(HANDLER),
                    &world,
                );
            removed
                .web_view
                .configuration()
                .userContentController()
                .removeScriptMessageHandlerForName_contentWorld(
                    &NSString::from_str(WAIT_HANDLER),
                    &world,
                );
            removed.web_view.removeFromSuperview();
            removed.clip.removeFromSuperview();
        }
    }

    /// Put `view` at (`x`, `y`) with size (`width`, `height`), in points from the top-left
    /// corner of the window's content view, and show or hide it.
    /// Let views be put in `window` (a window of this application, through its raw window
    /// handle), named `key` (WIN-0018). The application's first window, when it is that
    /// one, is given the name. Returns false when the handle is not an AppKit view in a
    /// window.
    pub fn add_window(&mut self, key: u64, window: &impl HasWindowHandle) -> bool {
        let Ok(handle) = window.window_handle() else {
            return false;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return false;
        };
        // SAFETY: The handle is borrowed from a live window for this call, so its NSView
        // is live; retaining it keeps it so while it is used here. On the main thread
        // (`self` exists only there).
        let view: Option<Retained<NSView>> =
            unsafe { Retained::retain(appkit.ns_view.as_ptr().cast()) };
        let Some(window) = view.and_then(|view| view.window()) else {
            return false;
        };
        let Some(content) = window.contentView() else {
            return false;
        };
        let mut hosts = self.hosts.borrow_mut();
        if let Some(host) = hosts
            .iter_mut()
            .find(|host| Retained::as_ptr(&host.window) == Retained::as_ptr(&window))
        {
            host.key = Some(key);
            return true;
        }
        hosts.retain(|host| host.key != Some(key));
        hosts.push(Host {
            key: Some(key),
            window,
            content,
        });
        true
    }

    /// Forget the window named `key`; it is closing. Views in it are moved out when they
    /// are placed next.
    pub fn remove_window(&mut self, key: u64) {
        self.hosts.borrow_mut().retain(|host| host.key != Some(key));
    }

    /// The content view of the window named `key`, or else the first window's.
    fn content_for(&self, key: u64) -> Retained<NSView> {
        self.hosts
            .borrow()
            .iter()
            .find(|host| host.key == Some(key))
            .map_or_else(|| self.host.clone(), |host| host.content.clone())
    }

    /// [`WebViews::place_clipped`] in the window named `key` ([`WebViews::add_window`]):
    /// a view shown in another window is moved there first. The view shows nothing and
    /// takes no clicks in `holes`, in the same points as `clip`: what the host draws there
    /// is seen (spec/engine/faces-themes.md#R89).
    pub fn place_in(
        &mut self,
        key: u64,
        view: ViewId,
        rect: [f64; 4],
        clip: [f64; 4],
        holes: &[[f64; 4]],
        visible: bool,
    ) {
        let content = self.content_for(key);
        let clip_view = match (self.views.get(&view), self.pdfs.get(&view)) {
            (Some(found), _) => Some(found.clip.clone()),
            (None, Some(found)) => Some(found.clip.clone()),
            _ => None,
        };
        if let (Some(clip_view), true) = (clip_view, visible) {
            // SAFETY: Generated bindings on live views on the main thread. The clip view
            // is retained by `self` across the move, so it is not deallocated when its
            // old superview lets it go.
            unsafe {
                let here = clip_view
                    .superview()
                    .is_some_and(|parent| Retained::as_ptr(&parent) == Retained::as_ptr(&content));
                if !here {
                    let had_keys = self.focused() == Some(view);
                    clip_view.removeFromSuperview();
                    content.addSubview(&clip_view);
                    if had_keys {
                        self.focus(Some(view));
                    }
                }
            }
        }
        let first = std::mem::replace(&mut self.host, content);
        self.place_clipped(view, rect, clip, visible);
        let clip_view = match (self.views.get(&view), self.pdfs.get(&view)) {
            (Some(found), _) => Some(&found.clip),
            (None, Some(found)) => Some(&found.clip),
            _ => None,
        };
        if let (Some(clip_view), true) = (clip_view, visible) {
            clip_view.set_holes(clip, holes);
        }
        self.host = first;
    }

    pub fn place(&mut self, view: ViewId, x: f64, y: f64, width: f64, height: f64, visible: bool) {
        let rect = [x, y, width, height];
        self.place_clipped(view, rect, rect, visible);
    }

    /// Put `view` at `rect` (x, y, width, height in points from the top-left corner of
    /// the window's content view) and show the part of it inside `clip`, or hide it. A
    /// hidden view keeps its size: a web view made smaller lays its page out again
    /// (WV-0023).
    pub fn place_clipped(&mut self, view: ViewId, rect: [f64; 4], clip: [f64; 4], visible: bool) {
        if self.pdfs.contains_key(&view) {
            self.pdf_place(view, rect, clip, visible);
            return;
        }
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // While the page fills the screen the web view is in WebKit's window, which sizes
        // it. A page the editor shows no more gives the screen back first (R102).
        if fullscreen_state(&found.web_view) != 0 {
            if !visible {
                leave_fullscreen(&found.web_view);
            }
            return;
        }
        // SAFETY: Generated bindings on live views; any frame is valid.
        unsafe {
            if !visible {
                if !found.clip.isHidden() {
                    found.clip.setHidden(true);
                }
                if self.focused() == Some(view) {
                    self.focus(None);
                }
                return;
            }
            let [x, y, width, height] = rect;
            let [cx, cy, cw, ch] = clip;
            let (width, height) = (width.max(1.0), height.max(1.0));
            let (cw, ch) = (cw.max(1.0), ch.max(1.0));
            // AppKit's origin is the bottom-left corner unless the superview is flipped.
            let host_y = if self.host.isFlipped() {
                cy
            } else {
                self.host.bounds().size.height - cy - ch
            };
            let outer = NSRect::new(NSPoint::new(cx, host_y), NSSize::new(cw, ch));
            // The web view in the clip view's coordinates.
            let inner_y = if found.clip.isFlipped() {
                y - cy
            } else {
                ch - (y - cy) - height
            };
            let inner = NSRect::new(NSPoint::new(x - cx, inner_y), NSSize::new(width, height));
            if found.clip.frame() != outer {
                found.clip.setFrame(outer);
            }
            if found.web_view.frame() != inner {
                found.web_view.setFrame(inner);
            }
            if found.clip.isHidden() {
                found.clip.setHidden(false);
            }
        }
    }

    /// Show `html` in `view` as the document at `base`, which is not fetched: for tests,
    /// which serve their pages from the loopback but need pages of a public site. The
    /// navigation is put to the navigation delegate as any other.
    pub fn load_html(&mut self, view: ViewId, html: &str, base: &str) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // SAFETY: Generated bindings with live arguments; a nil URL is allowed.
        unsafe {
            let base = NSURL::URLWithString(&NSString::from_str(base));
            found
                .web_view
                .loadHTMLString_baseURL(&NSString::from_str(html), base.as_deref());
        }
    }

    /// Start loading `url`. Returns at once. A string that is not a URL is reported as a
    /// failure.
    pub fn load(&mut self, view: ViewId, url: &str) {
        if self.hold_for_guard(view, url) {
            return;
        }
        if let Some(why) = &self.rules.guard_failed {
            if !crate::guard::may_load_without_guard(url) {
                let message = crate::guard::no_guard_refusal(why);
                self.shared.push(Event::Failed {
                    view,
                    url: Some(url.to_owned()),
                    message,
                    code: None,
                });
                return;
            }
        }
        if self.hold_load(view, url) {
            return;
        }
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // SAFETY: Generated bindings with live arguments.
        let started = unsafe {
            NSURL::URLWithString(&NSString::from_str(url)).map(|url| {
                let request = NSURLRequest::requestWithURL(&url);
                found.web_view.loadRequest(&request)
            })
        };
        if started.is_none() {
            self.shared.push(Event::Failed {
                view,
                url: Some(url.to_owned()),
                message: format!("{url} is not a URL WebKit accepts"),
                code: None,
            });
        }
    }

    /// Go `steps` entries forward in the view's own history (back if negative). Out of
    /// range does nothing.
    pub fn go(&mut self, view: ViewId, steps: i64) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        let Ok(steps) = isize::try_from(steps) else {
            return;
        };
        // SAFETY: Generated bindings on a live view. `itemAtIndex:` returns nil for an
        // index outside the list.
        unsafe {
            if let Some(item) = found.web_view.backForwardList().itemAtIndex(steps) {
                found.web_view.goToBackForwardListItem(&item);
            }
        }
    }

    pub fn reload(&mut self, view: ViewId) {
        if let Some(found) = self.views.get(&view) {
            // SAFETY: Generated binding on a live view.
            unsafe { found.web_view.reload() };
        }
    }

    /// Load the page again from its server, without what the view has cached.
    pub fn reload_from_origin(&mut self, view: ViewId) {
        if let Some(found) = self.views.get(&view) {
            // SAFETY: Generated binding on a live view.
            unsafe { found.web_view.reloadFromOrigin() };
        }
    }

    /// Copy, cut, paste or select all in the view, as the Edit menu's items do: WebKit acts
    /// on the page's selection or its focused field, with the system pasteboard.
    pub fn edit(&mut self, view: ViewId, action: crate::EditAction) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        let web_view = &*found.web_view;
        let none: Option<&objc2::runtime::AnyObject> = None;
        // SAFETY: `copy:`, `cut:`, `paste:` and `selectAll:` are NSResponder actions a
        // WKWebView implements; each takes a sender (nil here) and returns nothing.
        unsafe {
            match action {
                crate::EditAction::Copy => {
                    let _: () = msg_send![web_view, copy: none];
                }
                crate::EditAction::Cut => {
                    let _: () = msg_send![web_view, cut: none];
                }
                crate::EditAction::Paste => {
                    let _: () = msg_send![web_view, paste: none];
                }
                crate::EditAction::SelectAll => {
                    let _: () = msg_send![web_view, selectAll: none];
                }
            }
        }
    }

    pub fn stop(&mut self, view: ViewId) {
        if let Some(found) = self.views.get(&view) {
            // SAFETY: Generated binding on a live view.
            unsafe { found.web_view.stopLoading() };
        }
        self.refresh(view);
    }

    /// Report the view's state as an [`Event::State`] with [`Phase::Changed`].
    pub fn refresh(&mut self, view: ViewId) {
        if let Some(found) = self.views.get(&view) {
            let state = page_state(&found.web_view);
            self.shared.push(Event::State {
                view,
                phase: Phase::Changed,
                state,
            });
        }
    }

    /// Make the views of private pages from now on with Lockdown Mode (`on`, the default)
    /// or without (`web-private-lockdown`, spec/web/browser-security.md Q10).
    pub fn set_private_lockdown(&mut self, on: bool) {
        self.shared.private_lockdown.set(on);
    }

    /// Let the pages of the views made from now on fill the screen (`on`, the default) or
    /// not (`web-fullscreen`, spec/web/browser-security.md#R102).
    pub fn set_fullscreen(&mut self, on: bool) {
        self.shared.fullscreen.set(on);
    }

    /// Whether `view`'s page fills the screen, or is on its way there or back: WebKit has
    /// the web view in a window of its own meanwhile, and a stand-in where it was.
    pub fn is_fullscreen(&self, view: ViewId) -> bool {
        self.views
            .get(&view)
            .is_some_and(|found| fullscreen_state(&found.web_view) != 0)
    }

    /// Bring `view`'s page back from the full screen, if it fills it.
    pub fn leave_fullscreen(&mut self, view: ViewId) {
        if let Some(found) = self.views.get(&view) {
            leave_fullscreen(&found.web_view);
        }
    }

    /// Tell `view`'s script `message` (a JSON array: a name and its arguments) as the
    /// answer to the wait it posted, or when it next waits. This gives the page no user
    /// activation, as [`WebViews::eval`] does (spec/web/browser-security.md#R7). At most
    /// [`TOLD_MAX`] messages are kept for a script that does not wait; the oldest go.
    pub fn tell(&mut self, view: ViewId, message: &str) {
        if !self.views.contains_key(&view) {
            return;
        }
        let mut told = self.shared.told.borrow_mut();
        let entry = told.entry(view).or_default();
        if let Some(reply) = entry.reply.take() {
            reply_with(&reply, &format!("[{message}]"));
            return;
        }
        if entry.queue.len() >= TOLD_MAX {
            entry.queue.pop_front();
        }
        entry.queue.push_back(message.to_owned());
    }

    /// Run `script` in the main frame, in the injected script's world. Returns at once
    /// and reports nothing: a script that has something to say posts a message. WebKit
    /// runs it as a user gesture: only for what the owner did on the page (R7).
    pub fn eval(&mut self, view: ViewId, script: &str) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // SAFETY: Generated binding with live arguments; a nil frame means the main frame
        // and a nil completion handler is allowed.
        unsafe {
            let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD));
            found
                .web_view
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(script),
                    None,
                    &world,
                    None,
                );
        }
    }

    /// Show the page of `view` at `factor` times its natural size, laid out again for the
    /// width there is (what a browser's zoom does, not the magnification of a pinch).
    pub fn set_zoom(&mut self, view: ViewId, factor: f64) {
        if let Some(found) = self.views.get(&view) {
            // SAFETY: A generated binding called on a live view on the main thread.
            unsafe { found.web_view.setPageZoom(factor) };
        }
    }

    /// Give `view` a press or a release of the Down (or Up) arrow key, whoever is first
    /// responder: the page scrolls as it does for that key, with WebKit's own animation
    /// for as long as the key is held. The page sees the key like any other.
    pub fn key_scroll(&mut self, view: ViewId, down: bool, pressed: bool, repeat: bool) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // NSDownArrowFunctionKey and NSUpArrowFunctionKey, kVK_DownArrow and kVK_UpArrow.
        let (character, code) = if down {
            ('\u{f701}', 125)
        } else {
            ('\u{f700}', 126)
        };
        let characters = NSString::from_str(&character.to_string());
        let flags = NSEventModifierFlags::NSEventModifierFlagNumericPad
            | NSEventModifierFlags::NSEventModifierFlagFunction;
        // SAFETY: A generated constructor with a key event type, as it requires, and
        // `keyDown:` / `keyUp:` (NSResponder) sent to a live view with a live event.
        unsafe {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                if pressed { NSEventType::KeyDown } else { NSEventType::KeyUp },
                NSPoint::new(0.0, 0.0),
                flags,
                0.0,
                self.window.windowNumber(),
                None,
                &characters,
                &characters,
                pressed && repeat,
                code,
            );
            if let Some(event) = event {
                if pressed {
                    found.web_view.keyDown(&event);
                } else {
                    found.web_view.keyUp(&event);
                }
            }
        }
    }

    /// Download the next PDF view `view` would show, in any frame, instead of showing it
    /// (`on`), reported as [`Event::Downloaded`]; or show PDFs again.
    pub fn set_capture_pdf(&mut self, view: ViewId, on: bool) {
        let mut capture = self.shared.capture_pdf.borrow_mut();
        if on {
            capture.insert(view);
        } else {
            capture.remove(&view);
        }
    }

    /// Find the next (or previous) occurrence of `text` with WebKit's own find: it
    /// selects the match and scrolls to it. Case is ignored and the search wraps. Answers
    /// with [`Event::Found`].
    pub fn find(&mut self, view: ViewId, text: &str, backwards: bool) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        let shared = self.shared.clone();
        let block = RcBlock::new(move |result: NonNull<WKFindResult>| {
            // SAFETY: WebKit passes a live result for the duration of the call.
            let found = unsafe { result.as_ref().matchFound() };
            shared.push(Event::Found { view, found });
        });
        // SAFETY: Generated bindings with live arguments. WebKit copies the block.
        unsafe {
            let configuration = WKFindConfiguration::new();
            configuration.setBackwards(backwards);
            configuration.setCaseSensitive(false);
            configuration.setWraps(true);
            found
                .web_view
                .findString_withConfiguration_completionHandler(
                    &NSString::from_str(text),
                    Some(&configuration),
                    &block,
                );
        }
    }

    /// Why `url` may not load in any view: the local network guard could not be made and
    /// its host is not local (spec/web/browser.md#R164). Every navigation a view decides
    /// (a link, a redirect, a script's, back and forward, a reload, a window a page opens)
    /// asks this as [`WebViews::load`] does, so the guard fails closed everywhere.
    pub fn refused_without_guard(&self, url: &str) -> Option<String> {
        let why = self.rules.guard_failed.as_ref()?;
        (!crate::guard::may_load_without_guard(url)).then(|| crate::guard::no_guard_refusal(why))
    }

    /// Answer an [`Event::Policy`].
    pub fn decide(&mut self, request: u64, allow: bool) {
        let block = self.shared.policies.borrow_mut().remove(&request);
        if let Some((_, block)) = block {
            block.call((if allow {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }
    }

    /// Write a picture of what `view` shows to `path` as a PNG file. Answers with
    /// [`Event::Snapshot`]. The file is written on the main thread when the picture
    /// arrives; this is for tests and for looking at a page, not for the frame path.
    pub fn snapshot(&mut self, view: ViewId, path: &Path) {
        if self.pdfs.contains_key(&view) {
            self.pdf_snapshot(view, path);
            return;
        }
        let Some(found) = self.views.get(&view) else {
            return;
        };
        let shared = self.shared.clone();
        let path: PathBuf = path.to_owned();
        let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            // SAFETY: WebKit passes either a live image or a live error (or nil), valid
            // for the duration of the call.
            let result = match unsafe { (image.as_ref(), error.as_ref()) } {
                (Some(image), _) => png_of(image)
                    .ok_or_else(|| "the picture could not be encoded".to_owned())
                    .and_then(|bytes| {
                        std::fs::write(&path, bytes).map_err(|error| error.to_string())
                    }),
                // SAFETY: A property read of a live error.
                (None, Some(error)) => Err(error.localizedDescription().to_string()),
                (None, None) => Err("no picture".to_owned()),
            };
            shared.push(Event::Snapshot {
                view,
                path: path.clone(),
                error: result.err(),
            });
        });
        // SAFETY: Generated binding; a nil configuration means the visible part at its
        // own size. WebKit copies the block.
        unsafe {
            found
                .web_view
                .takeSnapshotWithConfiguration_completionHandler(None, &block);
        }
    }

    // ----- the keyboard --------------------------------------------------------------------

    /// The web view that has the keyboard: the window's first responder is it or a view
    /// inside it.
    pub fn focused(&self) -> Option<ViewId> {
        // The window that has the keyboard, or else the first.
        let window = self
            .hosts
            .borrow()
            .iter()
            .find(|host| host.window.isKeyWindow())
            .map_or_else(|| self.window.clone(), |host| host.window.clone());
        let responder = window.firstResponder()?;
        if self.ext.popup.is_some() && web_view_tag(&responder) == Some(EXTENSION_POPUP_VIEW) {
            return Some(EXTENSION_POPUP_VIEW);
        }
        focused_view(&self.views, &responder)
    }

    /// Whether the window is the one the system sends typed keys to.
    pub fn is_key_window(&self) -> bool {
        self.hosts
            .borrow()
            .iter()
            .any(|host| host.window.isKeyWindow())
    }

    /// Give the keyboard to web view `view`, or to the window's own view for `None`.
    pub fn focus(&mut self, view: Option<ViewId>) {
        if self.focused() == view {
            return;
        }
        let popup = self
            .ext
            .popup
            .as_ref()
            .filter(|_| view == Some(EXTENSION_POPUP_VIEW));
        let target: &NSView = match (popup, view.and_then(|view| self.views.get(&view))) {
            (Some(popup), _) => &popup.web_view,
            (None, Some(found)) => &found.web_view,
            (None, None) => {
                // The keyboard back to the windows' own views, in whichever had a page.
                for host in self.hosts.borrow().iter() {
                    let on_page = host
                        .window
                        .firstResponder()
                        .is_some_and(|r| web_view_tag(&r).is_some());
                    if on_page {
                        host.window.makeFirstResponder(Some(&host.content));
                    }
                }
                &self.host
            }
        };
        // The view's own window: a view may be in any of them.
        let window = target.window().unwrap_or_else(|| self.window.clone());
        window.makeFirstResponder(Some(target));
    }

    /// Have `filter` decide, for every key press in the window, who gets it, before any
    /// view sees it. It is given the key and the web view that has the keyboard, if one
    /// has. The keyboard is then given to the view it names and the key press goes on to
    /// it the usual way: through winit for [`KeyTarget::Host`], to WebKit for a page.
    ///
    /// `filter` runs on the main thread inside AppKit's event dispatch. It must not call
    /// back into this `WebViews`.
    pub fn set_key_filter(&mut self, filter: impl Fn(&Key, Option<ViewId>) -> KeyTarget + 'static) {
        *self.filter.borrow_mut() = Some(Box::new(filter));
        if self.monitor.is_some() {
            return;
        }
        let filter = self.filter.clone();
        let hosts = self.hosts.clone();
        // The monitor needs to know which views are web views. It cannot borrow `self`,
        // so it recognises them by class.
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a live event for the duration of the call; the
            // methods are property reads valid for key events, which the mask selects.
            let (key, window, host) = unsafe {
                let event = event.as_ref();
                let Some((window, host)) = host_of_event(&hosts, event.windowNumber()) else {
                    return event as *const NSEvent as *mut NSEvent;
                };
                let kind = event.r#type();
                if kind != NSEventType::KeyDown && kind != NSEventType::KeyUp {
                    return event as *const NSEvent as *mut NSEvent;
                }
                let flags = event.modifierFlags();
                let key = Key {
                    characters: event
                        .charactersIgnoringModifiers()
                        .map(|text| text.to_string())
                        .unwrap_or_default(),
                    key_code: event.keyCode(),
                    control: flags.contains(NSEventModifierFlags::NSEventModifierFlagControl),
                    option: flags.contains(NSEventModifierFlags::NSEventModifierFlagOption),
                    command: flags.contains(NSEventModifierFlags::NSEventModifierFlagCommand),
                    shift: flags.contains(NSEventModifierFlags::NSEventModifierFlagShift),
                };
                (key, window, host)
            };
            let responder = window.firstResponder();
            let focused = responder
                .as_ref()
                .and_then(|responder| web_view_tag(responder));
            // Whether the window's own view has the keyboard. A PDF view (PDFKit) that a
            // click made first responder is no web view, and would keep the editor's keys
            // (SPC pages down there) if only web views were taken it from (WV-0063).
            let host_has_keys = responder.as_ref().is_some_and(|responder| {
                std::ptr::eq(
                    Retained::as_ptr(responder).cast::<u8>(),
                    Retained::as_ptr(&host).cast::<u8>(),
                )
            });
            let target = match &*filter.borrow() {
                Some(filter) => filter(&key, focused),
                None => return event.as_ptr(),
            };
            // SAFETY: A property read of the live event AppKit passed.
            let up = unsafe { event.as_ref().r#type() } == NSEventType::KeyUp;
            if target == KeyTarget::HostKeepingFocus && focused.is_some() {
                // To the window's own view, the web view staying first responder: the
                // event is consumed here so that the page does not see it (WV-0062).
                // SAFETY: `keyDown:` / `keyUp:` (NSResponder) sent to the live host view
                // with the live event AppKit passed, on the main thread.
                unsafe {
                    if up {
                        host.keyUp(event.as_ref());
                    } else {
                        host.keyDown(event.as_ref());
                    }
                }
                return std::ptr::null_mut();
            }
            // Releases go where they would; only presses move the keyboard.
            if up {
                return event.as_ptr();
            }
            match target {
                KeyTarget::Host if !host_has_keys => {
                    window.makeFirstResponder(Some(&host));
                }
                KeyTarget::View(view) if focused != Some(view) => {
                    if let Some(web_view) = subview_with_tag(&host, view) {
                        window.makeFirstResponder(Some(&web_view));
                    }
                }
                _ => {}
            }
            event.as_ptr()
        });
        // SAFETY: Generated binding. AppKit copies the block and keeps it until the
        // monitor is removed (`Drop`).
        self.monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown | NSEventMask::KeyUp,
                &block,
            )
        };
        self.watch_side_buttons();
        self.watch_clicks();
    }

    /// Report the left button going down over a web view or a PDF view as
    /// [`Event::Pressed`], so that the host can select the window the view is in (WebKit
    /// and PDFKit take the click, and winit never sees it). The event goes on to the view
    /// as before.
    fn watch_clicks(&mut self) {
        if self.click_monitor.is_some() {
            return;
        }
        let hosts = self.hosts.clone();
        let shared = self.shared.clone();
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a live event for the duration of the call; the mask
            // selects left-mouse-down events, for which these are valid property reads.
            let (ours, point, command) = unsafe {
                let event = event.as_ref();
                (
                    host_of_event(&hosts, event.windowNumber()),
                    event.locationInWindow(),
                    event
                        .modifierFlags()
                        .contains(NSEventModifierFlags::NSEventModifierFlagCommand),
                )
            };
            let Some((_, host)) = ours else {
                return event.as_ptr();
            };
            // SAFETY: A hit test of the live content view, at a point in its window's
            // coordinates (the content view fills the window from its origin).
            let hit = unsafe { host.hitTest(point) };
            let view = hit
                .as_deref()
                .and_then(|hit| web_view_tag(hit).or_else(|| pdf_view_tag(hit)));
            if let Some(view) = view.filter(|view| *view != EXTENSION_POPUP_VIEW) {
                // A real Command-click, from the window server: a link it lands on may
                // open in a buffer of its own (spec/web/browser-security.md#R33).
                if command {
                    shared
                        .command_clicks
                        .borrow_mut()
                        .insert(view, std::time::Instant::now());
                }
                shared.push(Event::Pressed { view });
            }
            event.as_ptr()
        });
        // SAFETY: Generated binding. AppKit copies the block and keeps it until the
        // monitor is removed (`Drop`).
        self.click_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::LeftMouseDown,
                &block,
            )
        };
    }

    /// Report a press of the mouse's back or forward side button over a web view as
    /// [`Event::Navigate`] and keep it from the page; over the rest of the window it goes
    /// on to winit, which reports it as `MouseButton::Back` / `Forward`.
    fn watch_side_buttons(&mut self) {
        if self.nav_monitor.is_some() {
            return;
        }
        let hosts = self.hosts.clone();
        let shared = self.shared.clone();
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a live event for the duration of the call; the mask
            // selects other-mouse-down events, for which these are valid property reads.
            let (ours, button, point) = unsafe {
                let event = event.as_ref();
                (
                    host_of_event(&hosts, event.windowNumber()),
                    event.buttonNumber(),
                    event.locationInWindow(),
                )
            };
            // Button 3 is "back", 4 "forward" (the fourth and fifth buttons).
            let forward = match button {
                3 => false,
                4 => true,
                _ => return event.as_ptr(),
            };
            let Some((_, host)) = ours else {
                return event.as_ptr();
            };
            // SAFETY: A hit test of the live content view, at a point in its window's
            // coordinates (the content view fills the window from its origin).
            let hit = unsafe { host.hitTest(point) };
            let Some(view) = hit.as_deref().and_then(|hit| web_view_tag(hit)) else {
                return event.as_ptr();
            };
            shared.push(Event::Navigate { view, forward });
            std::ptr::null_mut()
        });
        // SAFETY: Generated binding. AppKit copies the block and keeps it until the
        // monitor is removed (`Drop`).
        self.nav_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::OtherMouseDown,
                &block,
            )
        };
    }

    /// What the script's messages have cost the main thread so far.
    pub fn message_cost(&self) -> MessageCost {
        self.shared.cost.get()
    }

    /// The window server's number for the window (what `screencapture -l` takes).
    pub fn window_number(&self) -> i64 {
        // SAFETY: A property read of a live window.
        unsafe { self.window.windowNumber() as i64 }
    }

    /// Where the shown part of web view `view` is, in points from the top-left corner of
    /// the window's content view (as [`WebViews::place_clipped`] takes it: x, y, width,
    /// height), the size of the web view itself, and whether it is shown. For tests.
    pub fn frame(&self, view: ViewId) -> Option<([f64; 4], [f64; 2], bool)> {
        if self.pdfs.contains_key(&view) {
            return self.pdf_frame(view);
        }
        let found = self.views.get(&view)?;
        // SAFETY: Property reads of live views.
        unsafe {
            let frame = found.clip.frame();
            let y = if self.host.isFlipped() {
                frame.origin.y
            } else {
                self.host.bounds().size.height - frame.origin.y - frame.size.height
            };
            let rect = [frame.origin.x, y, frame.size.width, frame.size.height];
            let size = found.web_view.frame().size;
            Some((rect, [size.width, size.height], !found.clip.isHidden()))
        }
    }

    /// The point (`x`, `y`) in points from the top-left corner of the page of `found`, in
    /// the window's coordinates.
    fn window_point(found: &View, x: f64, y: f64) -> NSPoint {
        // SAFETY: Property reads and a conversion on live views; a nil view means the
        // window.
        unsafe {
            let frame = found.web_view.frame();
            let in_clip = NSPoint::new(
                frame.origin.x + x,
                if found.clip.isFlipped() {
                    frame.origin.y + y
                } else {
                    frame.origin.y + frame.size.height - y
                },
            );
            found.clip.convertPoint_toView(in_clip, None)
        }
    }

    /// How many web views there are, and how many of them are shown.
    pub fn counts(&self) -> (usize, usize) {
        let shown = self
            .views
            .values()
            // SAFETY: A property read of a live view.
            .filter(|view| !unsafe { view.clip.isHidden() })
            .count();
        (self.views.len(), shown)
    }

    /// Post a click of the left mouse button at (`x`, `y`), in points from the top-left
    /// corner of web view `view`, as if the pointer had been there, with Command held if
    /// `command`. For tests.
    pub fn post_click(&mut self, view: ViewId, x: f64, y: f64, command: bool) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // SAFETY: Generated bindings on live objects. The event types are mouse types,
        // as the constructor requires; the point is converted to the window's
        // coordinates, where a nil view means the window.
        let location = Self::window_point(found, x, y);
        if command {
            // A window that is not key (the tests' is never shown, WV-0058) takes a posted
            // click as the one that would make it key, and WebKit follows no link: the
            // view is handed the events itself, and the click is noted as the event
            // monitor notes a real Command-click (`watch_clicks`).
            self.shared
                .command_clicks
                .borrow_mut()
                .insert(view, std::time::Instant::now());
        }
        // SAFETY: Generated bindings on live objects, on the main thread; the events are
        // made here and live for the calls.
        unsafe {
            for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
                let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    kind,
                    location,
                    if command {
                        NSEventModifierFlags::NSEventModifierFlagCommand
                    } else {
                        NSEventModifierFlags::empty()
                    },
                    0.0,
                    self.window.windowNumber(),
                    None,
                    0,
                    1,
                    1.0,
                );
                let Some(event) = event else { continue };
                if !command {
                    NSApplication::sharedApplication(self.mtm).postEvent_atStart(&event, false);
                } else if kind == NSEventType::LeftMouseDown {
                    found.web_view.mouseDown(&event);
                } else {
                    found.web_view.mouseUp(&event);
                }
            }
        }
    }

    /// Post one event of a two-finger scroll on the trackpad over the point (`x`, `y`) of
    /// `view` (in points from its top-left corner): `dx` and `dy` pixels, as the first
    /// event of the gesture (`phase` 1), one in its middle (2) or its last (4). The view
    /// is handed the event itself (`scrollWheel:`): posted to AppKit's queue such an
    /// event reached no view when it was tried. So this exercises the view's scrolling
    /// and not the path from the trackpad to the view, and a swipe between pages, which
    /// WebKit tracks through the queue, cannot be made this way. For tests and
    /// measurements.
    pub fn post_scroll(&mut self, view: ViewId, x: f64, y: f64, dx: i32, dy: i32, phase: u8) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        // SAFETY: CoreGraphics calls with a null event source (allowed) and plain
        // values; the event they return is owned here and released after AppKit has
        // made its own event from it. The message send is `+[NSEvent eventWithCGEvent:]`
        // with that live event.
        let in_window = Self::window_point(found, x, y);
        unsafe {
            let on_screen = self.window.convertPointToScreen(in_window);
            // CoreGraphics counts from the top of the main display.
            let display = CGDisplayBounds(CGMainDisplayID());
            let location = NSPoint::new(on_screen.x, display.size.height - on_screen.y);
            let raw = CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 2, dy, dx, 0);
            if raw.is_null() {
                return;
            }
            CGEventSetLocation(raw, location);
            // kCGScrollWheelEventIsContinuous, kCGScrollWheelEventScrollPhase.
            CGEventSetIntegerValueField(raw, 88, 1);
            CGEventSetIntegerValueField(raw, 99, i64::from(phase));
            let event: Option<Retained<NSEvent>> =
                msg_send_id![NSEvent::class(), eventWithCGEvent: raw];
            CFRelease(raw.cast());
            if let Some(event) = event {
                // A sideways gesture is a swipe between pages: WebKit starts tracking at
                // the first event and takes the rest from the queue itself.
                if dy == 0 && phase != 1 {
                    NSApplication::sharedApplication(self.mtm).postEvent_atStart(&event, false);
                } else {
                    found.web_view.scrollWheel(&event);
                }
            }
        }
    }

    /// Give `view` a press and a release of `key`, whoever is first responder: the page
    /// sees the key as if typed (ESC in normal state, WV-0062).
    pub fn send_key(&mut self, view: ViewId, key: &Key) {
        let Some(found) = self.views.get(&view) else {
            return;
        };
        let mut flags = NSEventModifierFlags::empty();
        for (on, flag) in [
            (
                key.control,
                NSEventModifierFlags::NSEventModifierFlagControl,
            ),
            (key.option, NSEventModifierFlags::NSEventModifierFlagOption),
            (
                key.command,
                NSEventModifierFlags::NSEventModifierFlagCommand,
            ),
            (key.shift, NSEventModifierFlags::NSEventModifierFlagShift),
        ] {
            if on {
                flags |= flag;
            }
        }
        let characters = NSString::from_str(&key.characters);
        for pressed in [true, false] {
            // SAFETY: A generated constructor with a key event type, as it requires, and
            // `keyDown:` / `keyUp:` (NSResponder) sent to a live view with a live event.
            unsafe {
                let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    if pressed { NSEventType::KeyDown } else { NSEventType::KeyUp },
                    NSPoint::new(0.0, 0.0),
                    flags,
                    0.0,
                    self.window.windowNumber(),
                    None,
                    &characters,
                    &characters,
                    false,
                    key.key_code,
                );
                if let Some(event) = event {
                    if pressed {
                        found.web_view.keyDown(&event);
                    } else {
                        found.web_view.keyUp(&event);
                    }
                }
            }
        }
    }

    /// Post a key press to the window as if it had been typed: it goes through AppKit's
    /// queue, the key filter and the first responder. For tests. The window need not be
    /// the key window of the system, but the application has to be running its event loop.
    pub fn post_key(&mut self, key: &Key) {
        let mut flags = NSEventModifierFlags::empty();
        for (on, flag) in [
            (
                key.control,
                NSEventModifierFlags::NSEventModifierFlagControl,
            ),
            (key.option, NSEventModifierFlags::NSEventModifierFlagOption),
            (
                key.command,
                NSEventModifierFlags::NSEventModifierFlagCommand,
            ),
            (key.shift, NSEventModifierFlags::NSEventModifierFlagShift),
        ] {
            if on {
                flags |= flag;
            }
        }
        let characters = NSString::from_str(&key.characters);
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            // SAFETY: Generated bindings. The event type is a key type, as the
            // constructor requires; the other arguments are plain values.
            unsafe {
                let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    kind,
                    NSPoint::new(0.0, 0.0),
                    flags,
                    0.0,
                    self.window.windowNumber(),
                    None,
                    &characters,
                    &characters,
                    false,
                    key.key_code,
                );
                if let Some(event) = event {
                    NSApplication::sharedApplication(self.mtm).postEvent_atStart(&event, false);
                }
            }
        }
    }
}

/// A CoreGraphics event, which this file only ever holds by pointer.
#[repr(C)]
struct CGEvent {
    _opaque: [u8; 0],
}

// SAFETY: `CGEventRef` is a pointer to the opaque struct `__CGEvent`.
unsafe impl objc2::RefEncode for CGEvent {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("__CGEvent", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreateScrollWheelEvent2(
        source: *const std::ffi::c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut CGEvent;
    fn CGEventSetIntegerValueField(event: *mut CGEvent, field: u32, value: i64);
    fn CGEventSetLocation(event: *mut CGEvent, location: NSPoint);
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> NSRect;
}

// ----- quarantine (SEC-0087) ----------------------------------------------------------------

extern "C" {
    /// The C library's `setxattr(2)` (macOS's, with a position and options).
    fn setxattr(
        path: *const std::ffi::c_char,
        name: *const std::ffi::c_char,
        value: *const std::ffi::c_void,
        size: usize,
        position: u32,
        options: std::ffi::c_int,
    ) -> std::ffi::c_int;
}

/// The extended attribute Launch Services and Gatekeeper read.
const QUARANTINE: &std::ffi::CStr = c"com.apple.quarantine";

/// Mark the downloaded file `path` as from the internet, as Safari does: opened from the
/// Finder, an application or a script in it is checked by Gatekeeper and asked about
/// first. The value is flags (`0081`: downloaded, Gatekeeper to check), the time in hex
/// and the agent's name.
pub(crate) fn quarantine(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // A UUID per download, so that Gatekeeper and the quarantine database can tell each
    // (spec/web/browser-security.md#R23).
    let uuid = NSUUID::UUID().UUIDString().to_string();
    let value = format!("0081;{secs:08x};edom;{uuid}");
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("a path with a NUL"))?;
    // SAFETY: `path` and `QUARANTINE` are NUL-terminated strings that live across the
    // call, and `value` is `value.len()` readable bytes; position and options are 0.
    let result = unsafe {
        setxattr(
            path.as_ptr(),
            QUARANTINE.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Where a download came from, as Finder's "Where from" shows it: the extended attribute
/// `com.apple.metadata:kMDItemWhereFroms`, a binary property list of `urls` (the
/// download's URL, then the page's) (spec/web/browser-security.md#R23). Not for a private
/// page's download.
pub(crate) fn mark_where_from(path: &Path, urls: &[&str]) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    const WHERE_FROMS: &std::ffi::CStr = c"com.apple.metadata:kMDItemWhereFroms";
    /// `NSPropertyListBinaryFormat_v1_0`.
    const BINARY: usize = 200;
    let urls: Vec<Retained<NSString>> = urls
        .iter()
        .filter(|u| !u.is_empty())
        .map(|u| NSString::from_str(u))
        .collect();
    if urls.is_empty() {
        return Ok(());
    }
    let array = NSArray::from_vec(urls);
    let Some(class) = AnyClass::get("NSPropertyListSerialization") else {
        return Err(std::io::Error::other("no NSPropertyListSerialization"));
    };
    // SAFETY: `dataWithPropertyList:format:options:error:` is a class method of
    // NSPropertyListSerialization taking an object, an NSUInteger format, NSUInteger
    // options and a nullable NSError out-pointer, returning a retained-autoreleased
    // NSData or nil; an array of strings is a valid property list.
    let data: Option<Retained<NSData>> = unsafe {
        msg_send_id![
            class,
            dataWithPropertyList: &*array,
            format: BINARY,
            options: 0usize,
            error: std::ptr::null_mut::<*mut NSError>()
        ]
    };
    let Some(data) = data else {
        return Err(std::io::Error::other(
            "the URLs could not be written as a list",
        ));
    };
    let bytes = data.bytes();
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("a path with a NUL"))?;
    // SAFETY: `path` and `WHERE_FROMS` are NUL-terminated strings that live across the
    // call, and `bytes` is `bytes.len()` readable bytes; position and options are 0.
    let result = unsafe {
        setxattr(
            path.as_ptr(),
            WHERE_FROMS.as_ptr(),
            bytes.as_ptr().cast(),
            bytes.len(),
            0,
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: *const std::ffi::c_void);
    fn CFArrayGetCount(array: *const std::ffi::c_void) -> isize;
    fn CFArrayGetValueAtIndex(
        array: *const std::ffi::c_void,
        index: isize,
    ) -> *const std::ffi::c_void;
}

// ----- the security indicator and the progress line (P-02) --------------------------------

/// The key paths of a web view that are observed: each change is reported as an event, so
/// nothing has to ask the view on every frame.
const OBSERVED: [&str; 3] = [
    "estimatedProgress",
    "hasOnlySecureContent",
    "fullscreenState",
];

/// `WKFullscreenStateInFullscreen`; 0 is not in full screen, 1 entering, 3 leaving.
const IN_FULLSCREEN: isize = 2;
/// How long the notice of a page that fills the screen stays, in seconds.
const FULLSCREEN_NOTICE_SECONDS: f64 = 4.0;

/// `web_view`'s `fullscreenState` (macOS 13; edom needs 14).
fn fullscreen_state(web_view: &WKWebView) -> isize {
    // SAFETY: `fullscreenState` is a property of WKWebView of type `WKFullscreenState`, an
    // `NSInteger` enumeration, read on the main thread (the view exists only there).
    unsafe { msg_send![web_view, fullscreenState] }
}

/// Bring `web_view` back from the full screen if it fills it.
fn leave_fullscreen(web_view: &WKWebView) {
    if fullscreen_state(web_view) == 0 {
        return;
    }
    let done = RcBlock::new(|| {});
    // SAFETY: `closeAllMediaPresentationsWithCompletionHandler:` (macOS 12) takes a block
    // with no arguments, which WebKit copies.
    unsafe {
        let _: () = msg_send![web_view, closeAllMediaPresentationsWithCompletionHandler: &*done];
    }
}

/// Say whose page fills the screen, over the page, for [`FULLSCREEN_NOTICE_SECONDS`]. The
/// notice is a view of edom's in WebKit's full screen window, above the web view: nothing
/// of the page can cover, change or see it (spec/web/browser-security.md#R102).
fn fullscreen_notice(web_view: &WKWebView) {
    // SAFETY: A property read of a live web view.
    let host = unsafe { web_view.URL() }
        // SAFETY: A property read of a live URL.
        .and_then(|url| unsafe { url.host() })
        .map(|host| host.to_string())
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| "A page".to_owned());
    // The end of a host is what says whose it is; a long one is cut at its start.
    let cut = host.chars().count().saturating_sub(80);
    let host: String = host.chars().skip(cut).collect();
    let mark = if cut > 0 { "…" } else { "" };
    let text = NSString::from_str(&format!("  {mark}{host} fills the screen. ESC leaves.  "));
    let (Some(field), Some(color), Some(font)) = (
        AnyClass::get("NSTextField"),
        AnyClass::get("NSColor"),
        AnyClass::get("NSFont"),
    ) else {
        return;
    };
    let Some(content) = web_view.window().and_then(|window| window.contentView()) else {
        return;
    };
    // SAFETY: AppKit's documented methods with the types it declares, on live objects on
    // the main thread. `labelWithString:` returns a new NSTextField, an NSView. The delayed
    // `removeFromSuperview` takes no argument (the nil it is given is ignored) and keeps
    // the label alive until it has run; a label whose window has gone removes itself from
    // nothing.
    unsafe {
        let label: Retained<NSView> = msg_send_id![field, labelWithString: &*text];
        let white: Retained<NSObject> = msg_send_id![color, whiteColor];
        let black: Retained<NSObject> = msg_send_id![color, blackColor];
        let large: Retained<NSObject> = msg_send_id![font, systemFontOfSize: 20.0_f64];
        let _: () = msg_send![&label, setFont: &*large];
        let _: () = msg_send![&label, setTextColor: &*white];
        let _: () = msg_send![&label, setBackgroundColor: &*black];
        let _: () = msg_send![&label, setDrawsBackground: true];
        let _: () = msg_send![&label, sizeToFit];
        let (bounds, size) = (content.bounds().size, label.frame().size);
        let x = ((bounds.width - size.width) / 2.0).max(0.0);
        let down = 48.0;
        let y = if content.isFlipped() {
            down
        } else {
            bounds.height - down - size.height
        };
        label.setFrameOrigin(NSPoint::new(x, y));
        content.addSubview(&label);
        let nothing: *const AnyObject = std::ptr::null();
        let _: () = msg_send![
            &label,
            performSelector: objc2::sel!(removeFromSuperview),
            withObject: nothing,
            afterDelay: FULLSCREEN_NOTICE_SECONDS
        ];
    }
}

/// `NSKeyValueObservingOptionNew`.
const OBSERVE_NEW: usize = 1;

/// Start observing `web_view` for [`OBSERVED`], with `delegate` as the observer. Paired
/// with [`unobserve`] before either is released: KVO does not retain the observer.
fn observe(web_view: &WKWebView, delegate: &Delegate) {
    for key in OBSERVED {
        let key = NSString::from_str(key);
        // SAFETY: `addObserver:forKeyPath:options:context:` (NSObject, NSKeyValueObserving)
        // takes an object, an NSString, an NSUInteger and a pointer, and returns void.
        // Both objects are live; the context is not used. `destroy` removes the observer
        // before the delegate and the view are let go of.
        unsafe {
            let _: () = msg_send![
                web_view,
                addObserver: delegate,
                forKeyPath: &*key,
                options: OBSERVE_NEW,
                context: std::ptr::null_mut::<std::ffi::c_void>()
            ];
        }
    }
}

/// Stop what [`observe`] started.
fn unobserve(web_view: &WKWebView, delegate: &Delegate) {
    for key in OBSERVED {
        let key = NSString::from_str(key);
        // SAFETY: `removeObserver:forKeyPath:` takes an object and an NSString; the pair
        // was registered by `observe`, once, so it does not raise.
        unsafe {
            let _: () = msg_send![web_view, removeObserver: delegate, forKeyPath: &*key];
        }
    }
}

/// The opaque struct behind `SecTrustRef`.
#[repr(C)]
struct SecTrust {
    _private: [u8; 0],
}

// SAFETY: `SecTrustRef` is a pointer to the opaque struct `__SecTrust`.
unsafe impl objc2::RefEncode for SecTrust {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("__SecTrust", &[]));
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    /// macOS 12 and later. Returns a `CFArrayRef` of `SecCertificateRef`, owned.
    fn SecTrustCopyCertificateChain(trust: *mut SecTrust) -> *const std::ffi::c_void;
    /// The DER bytes of a certificate: a `CFDataRef`, owned.
    fn SecCertificateCopyData(certificate: *const std::ffi::c_void) -> *const std::ffi::c_void;
    /// Returns a `CFStringRef`, owned, or null.
    fn SecCertificateCopySubjectSummary(
        certificate: *const std::ffi::c_void,
    ) -> *const std::ffi::c_void;
}

/// The SHA-256 (hex) and the subject of the server's own certificate in `trust`, the first
/// of its chain. Reads what the connection presented; evaluates nothing.
fn leaf_certificate(trust: *mut SecTrust) -> Option<(String, String)> {
    if trust.is_null() {
        return None;
    }
    // SAFETY: `trust` is a live `SecTrustRef` for the call. The chain is an owned
    // `CFArrayRef` released below; its first element is a `SecCertificateRef` it owns.
    // `SecCertificateCopyData` returns an owned `CFDataRef` whose bytes are read while it
    // lives and then released; the summary is an owned `CFStringRef`, toll-free bridged
    // to `NSString`, copied out and released.
    unsafe {
        let chain = SecTrustCopyCertificateChain(trust);
        if chain.is_null() {
            return None;
        }
        if CFArrayGetCount(chain) < 1 {
            CFRelease(chain);
            return None;
        }
        let leaf = CFArrayGetValueAtIndex(chain, 0);
        let data = SecCertificateCopyData(leaf);
        let fingerprint = if data.is_null() {
            None
        } else {
            let length = CFDataGetLength(data).max(0) as usize;
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data), length);
            let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
            CFRelease(data);
            Some(
                digest
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
            )
        };
        let summary = SecCertificateCopySubjectSummary(leaf);
        let subject = if summary.is_null() {
            String::new()
        } else {
            let text = (*summary.cast::<NSString>()).to_string();
            CFRelease(summary);
            text
        };
        CFRelease(chain);
        fingerprint.map(|fingerprint| (fingerprint, subject))
    }
}

/// The subject of each certificate of the chain the server of `web_view`'s document
/// presented, leaf first, or `None` if the document did not come over TLS. Reads what
/// WebKit kept from the connection: nothing is evaluated again and nothing goes to the
/// network (`SecTrustEvaluateWithError` may, and must not run on the main thread).
fn certificate_chain(web_view: &WKWebView) -> Option<Vec<String>> {
    // SAFETY: `serverTrust` is a WKWebView property returning a `SecTrustRef` or nil, not
    // retained for the caller (a getter); the view keeps it alive for this call.
    let trust: *mut SecTrust = unsafe { msg_send![web_view, serverTrust] };
    if trust.is_null() {
        return None;
    }
    // SAFETY: `trust` is a live `SecTrustRef`; the array returned is ours and released
    // below. Its elements are `SecCertificateRef`s owned by the array, read while it lives.
    // Each summary is a `CFStringRef` we own, toll-free bridged to `NSString`: it is read
    // as one, copied out and released.
    unsafe {
        let chain = SecTrustCopyCertificateChain(trust);
        if chain.is_null() {
            return Some(Vec::new());
        }
        let mut subjects = Vec::new();
        for index in 0..CFArrayGetCount(chain) {
            let certificate = CFArrayGetValueAtIndex(chain, index);
            let summary = SecCertificateCopySubjectSummary(certificate);
            if summary.is_null() {
                subjects.push(String::new());
                continue;
            }
            subjects.push((*summary.cast::<NSString>()).to_string());
            CFRelease(summary);
        }
        CFRelease(chain);
        Some(subjects)
    }
}

impl Delegate {
    /// Report what is known about the security of the document `web_view` shows.
    fn security(&self, web_view: &WKWebView) {
        // SAFETY: A property read of a live web view.
        let only_secure = unsafe { web_view.hasOnlySecureContent() };
        self.ivars().shared.push(Event::Security {
            view: self.ivars().view.get(),
            only_secure,
            certificates: certificate_chain(web_view),
        });
    }

    /// An observed key path of `object`, a web view of ours, changed.
    fn observed(&self, key_path: &str, object: &AnyObject) {
        // SAFETY: Only web views are observed ([`observe`]), each by its own delegate, so
        // `object` is a live `WKWebView` for the duration of the callback.
        let web_view = unsafe { &*(object as *const AnyObject).cast::<WKWebView>() };
        match key_path {
            "estimatedProgress" => {
                // SAFETY: A property read of a live web view.
                let progress = unsafe { web_view.estimatedProgress() };
                self.ivars().shared.push(Event::Progress {
                    view: self.ivars().view.get(),
                    per_mille: (progress.clamp(0.0, 1.0) * 1000.0).round() as u16,
                });
            }
            "hasOnlySecureContent" => self.security(web_view),
            "fullscreenState" => {
                let state = fullscreen_state(web_view);
                if state == IN_FULLSCREEN {
                    fullscreen_notice(web_view);
                }
                // The host places the view again once WebKit has put it back.
                self.ivars().shared.push(Event::Fullscreen {
                    view: self.ivars().view.get(),
                    on: state != 0,
                });
            }
            _ => {}
        }
    }
}

/// The pasteboard types of nspasteboard.org that say an item is not for keeping: a
/// password manager's copy (concealed), a value meant for one paste (transient), or one an
/// application made up (auto-generated). Clipboard histories skip them; so does edom's
/// kill ring after one yank (P-09).
const MARKERS: [&str; 3] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "org.nspasteboard.AutoGeneratedType",
];

/// The longest text taken from the pasteboard, in UTF-16 units: 16 Mi.
const MAX_PASTED: usize = 16 << 20;

/// Text another application put on the pasteboard ([`Clipboard::changed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pasted {
    pub text: String,
    /// The item carries one of the nspasteboard.org markers: concealed, transient or
    /// auto-generated.
    pub marked: bool,
}

/// The system clipboard (the general pasteboard), as plain text.
///
/// It remembers the pasteboard's change count, so that it can tell text put there by
/// another application from text it wrote itself.
#[derive(Debug)]
pub struct Clipboard {
    seen: isize,
    /// A pasteboard of its own instead of the general one, for tests.
    name: Option<String>,
}

impl Clipboard {
    /// A clipboard that has seen nothing yet: the first [`Clipboard::changed`] reports
    /// the text the pasteboard holds, so what was copied before the application started
    /// can be pasted in it.
    pub fn new() -> Clipboard {
        Clipboard {
            seen: -1,
            name: None,
        }
    }

    /// A clipboard on the pasteboard named `name` (made if there is none), not the
    /// general one: for tests, which must leave the owner's clipboard alone.
    pub fn named(name: &str) -> Clipboard {
        Clipboard {
            seen: -1,
            name: Some(name.to_owned()),
        }
    }

    fn pasteboard(&self) -> Retained<NSPasteboard> {
        // SAFETY: Generated constructors of the shared pasteboards, with a live string.
        unsafe {
            match &self.name {
                Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
                None => NSPasteboard::generalPasteboard(),
            }
        }
    }

    /// The text of the pasteboard, if something other than [`Clipboard::write`] has
    /// changed the pasteboard since the last call, and whether the item is marked as not
    /// for keeping. A pasteboard emptied, or holding no text or too much, is reported as
    /// empty text, so the editor forgets a password manager's item it held
    /// (spec/input/evil.md#R140).
    pub fn changed(&mut self) -> Option<Pasted> {
        let pasteboard = self.pasteboard();
        let nothing = Pasted {
            text: String::new(),
            marked: false,
        };
        // SAFETY: Generated bindings on a live pasteboard; `stringForType` returns a
        // retained string or nil, `types` an array of strings or nil.
        unsafe {
            let count = pasteboard.changeCount();
            if count == self.seen {
                return None;
            }
            self.seen = count;
            let Some(text) = pasteboard.stringForType(NSPasteboardTypeString) else {
                return Some(nothing);
            };
            // A huge item is not copied into the kill ring: it would hold up the key that
            // looked (A-20).
            if text.length() > MAX_PASTED {
                return Some(nothing);
            }
            let text = text.to_string();
            let marked = pasteboard.types().is_some_and(|types| {
                types
                    .iter()
                    .any(|kind| MARKERS.contains(&kind.to_string().as_str()))
            });
            Some(Pasted { text, marked })
        }
    }

    /// Make `text` the pasteboard's content; `concealed` marks it as a secret
    /// (`org.nspasteboard.ConcealedType`), which clipboard histories do not keep.
    pub fn write(&mut self, text: &str, concealed: bool) {
        let pasteboard = self.pasteboard();
        // SAFETY: Generated bindings on a live pasteboard with live strings and data.
        // `declareTypes:owner:` takes an array of type strings and a nil owner.
        unsafe {
            pasteboard.clearContents();
            if concealed {
                let types = NSArray::from_vec(vec![
                    NSString::from_str(&NSPasteboardTypeString.to_string()),
                    NSString::from_str(MARKERS[0]),
                ]);
                pasteboard.declareTypes_owner(&types, None);
                pasteboard.setData_forType(Some(&NSData::new()), &NSString::from_str(MARKERS[0]));
            }
            pasteboard.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
            self.seen = pasteboard.changeCount();
        }
    }

    /// Make the files and directories at `files` (absolute paths) the pasteboard's content,
    /// an item with a file URL each, as the Finder's Copy does. Whether the pasteboard took
    /// them.
    pub fn write_files(&mut self, files: &[std::path::PathBuf]) -> bool {
        let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = files
            .iter()
            .filter_map(|path| path.to_str())
            // SAFETY: A generated constructor with a live string.
            .map(|path| unsafe { NSURL::fileURLWithPath(&NSString::from_str(path)) })
            .map(ProtocolObject::from_retained)
            .collect();
        let pasteboard = self.pasteboard();
        // SAFETY: Generated bindings on a live pasteboard; `writeObjects:` takes an array of
        // objects that write themselves to a pasteboard, as NSURL does, and retains them.
        unsafe {
            pasteboard.clearContents();
            let taken = pasteboard.writeObjects(&NSArray::from_vec(urls));
            self.seen = pasteboard.changeCount();
            taken
        }
    }

    /// The paths of the files the pasteboard's items name, for tests.
    pub fn files(&self) -> Vec<std::path::PathBuf> {
        // SAFETY: Generated bindings on a live pasteboard and its items.
        unsafe {
            let items = self.pasteboard().pasteboardItems();
            items
                .iter()
                .flat_map(|items| items.iter())
                .filter_map(|item| item.stringForType(NSPasteboardTypeFileURL))
                .filter_map(|url| NSURL::URLWithString(&url)?.path())
                .map(|path| path.to_string().into())
                .collect()
        }
    }

    /// The types the pasteboard's item has, for tests.
    pub fn types(&self) -> Vec<String> {
        // SAFETY: A generated binding on a live pasteboard.
        unsafe { self.pasteboard().types() }
            .map(|types| types.iter().map(|kind| kind.to_string()).collect())
            .unwrap_or_default()
    }

    /// Put `text` on the pasteboard as another application would, with the marker types
    /// `markers`, for tests.
    pub fn put_as_other(&mut self, text: &str, markers: &[&str]) {
        let pasteboard = self.pasteboard();
        // SAFETY: As in `write`.
        unsafe {
            pasteboard.clearContents();
            let mut types = vec![NSString::from_str(&NSPasteboardTypeString.to_string())];
            types.extend(markers.iter().map(|kind| NSString::from_str(kind)));
            pasteboard.declareTypes_owner(&NSArray::from_vec(types), None);
            for kind in markers {
                pasteboard.setData_forType(Some(&NSData::new()), &NSString::from_str(kind));
            }
            pasteboard.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
        }
    }

    /// Empty the pasteboard as another application would (a password manager's clear after
    /// a while), for tests.
    pub fn clear_as_other(&mut self) {
        let pasteboard = self.pasteboard();
        // SAFETY: A generated binding on a live pasteboard; `clearContents` returns the new
        // change count.
        unsafe {
            pasteboard.clearContents();
        }
    }

    /// Remove a pasteboard made with [`Clipboard::named`].
    pub fn release(self) {
        if self.name.is_some() {
            let pasteboard = self.pasteboard();
            // SAFETY: `releaseGlobally` (NSPasteboard) takes nothing and returns void; the
            // pasteboard is a live one of our own.
            let _: () = unsafe { msg_send![&*pasteboard, releaseGlobally] };
        }
    }
}

impl Default for Clipboard {
    fn default() -> Clipboard {
        Clipboard::new()
    }
}

/// Hide the application, as its Hide menu item would. The application that was active
/// before it gets the keyboard back. Does nothing off the main thread.
pub fn hide_application() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).hide(None);
    }
}

/// Bring the application to the front, unhidden, as a click on its Dock icon would: another
/// launch of edom handed its request to this one (decision 0036). Does nothing off the main
/// thread.
pub fn activate_application() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: `unhide:` takes an optional sender, here none, on the main thread
        // (`mtm`), as the Hide menu item's counterpart does.
        unsafe { app.unhide(None) };
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

// ----- secure event input while a secret is typed (spec/shell/app#R110) ---------------------

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    // `<HIToolbox/CarbonEvents.h>`: a process-wide count; while it is above zero no other
    // process (an event tap, an app with Input Monitoring) sees the keys typed.
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

/// Whether this process has secure event input on: the count is kept at one at most.
static SECURE_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turn macOS's secure event input on or off, keeping the system's count balanced: a
/// second `true` or a `false` while it is off does nothing (spec/shell/app#R110). Safe to
/// call from any thread and from a panic's guard.
pub fn set_secure_input(on: bool) {
    use std::sync::atomic::Ordering;
    if SECURE_INPUT.swap(on, Ordering::SeqCst) == on {
        return;
    }
    // SAFETY: both functions take nothing and change only the process's secure-input
    // count; the swap above makes each `Enable` matched by one `Disable`.
    unsafe {
        if on {
            EnableSecureEventInput();
        } else {
            DisableSecureEventInput();
        }
    }
}

/// Whether [`set_secure_input`] has it on.
pub fn secure_input_on() -> bool {
    SECURE_INPUT.load(std::sync::atomic::Ordering::SeqCst)
}

// ----- text the system types with no key press (spec/input/keymaps.md#R110) -----------------
//
// winit's view passes `insertText:replacementRange:` on only when it ends a composition
// (marked text): the Character Viewer's emoji and symbols, and Dictation when it does not
// compose first, call it with no marked text and no key press, and winit drops the text.
// The view's class has its `insertText:replacementRange:` and `keyDown:` replaced here by
// functions that call winit's own, except for text that comes outside a key press with no
// marked text: that is kept for the shell ([`take_system_text`]), which is woken for it.

/// `insertText:replacementRange:`: self, _cmd, the text (an NSString or an
/// NSAttributedString), the range it replaces.
type InsertTextImp =
    extern "C" fn(*mut AnyObject, objc2::runtime::Sel, *mut AnyObject, objc2_foundation::NSRange);
/// `keyDown:`: self, _cmd, the event.
type KeyDownImp = extern "C" fn(*mut AnyObject, objc2::runtime::Sel, *mut AnyObject);

/// The most texts kept for the shell before it takes them; later ones are dropped.
const SYSTEM_TEXT_KEPT: usize = 64;

thread_local! {
    /// winit's own implementations, once they are replaced. AppKit calls both on the main
    /// thread, where they were replaced.
    static TEXT_INPUT_ORIGINALS: Cell<Option<(InsertTextImp, KeyDownImp)>> =
        const { Cell::new(None) };
    /// How deep inside `keyDown:` the view is: text inserted there is the key's.
    static IN_KEY_DOWN: Cell<u32> = const { Cell::new(0) };
    /// The text kept for the shell, oldest first.
    static SYSTEM_TEXT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// What wakes the shell for it.
    static SYSTEM_TEXT_WAKE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

extern "C" fn system_key_down(
    this: *mut AnyObject,
    cmd: objc2::runtime::Sel,
    event: *mut AnyObject,
) {
    let Some((_, key_down)) = TEXT_INPUT_ORIGINALS.with(Cell::get) else {
        return;
    };
    IN_KEY_DOWN.with(|depth| depth.set(depth.get().saturating_add(1)));
    key_down(this, cmd, event);
    IN_KEY_DOWN.with(|depth| depth.set(depth.get().saturating_sub(1)));
}

extern "C" fn system_insert_text(
    this: *mut AnyObject,
    cmd: objc2::runtime::Sel,
    string: *mut AnyObject,
    range: objc2_foundation::NSRange,
) {
    let Some((insert, _)) = TEXT_INPUT_ORIGINALS.with(Cell::get) else {
        return;
    };
    let in_key_down = IN_KEY_DOWN.with(Cell::get) > 0;
    // SAFETY: `this` is the live view AppKit sends `insertText:` to, which implements
    // NSTextInputClient's `hasMarkedText` (a BOOL, no arguments); on the main thread.
    let marked: bool = !this.is_null() && unsafe { msg_send![this, hasMarkedText] };
    if in_key_down || marked || string.is_null() {
        // A key's own text, or the end of a composition: winit's, as before.
        insert(this, cmd, string, range);
        return;
    }
    // SAFETY: AppKit passes a live string object for the duration of the call.
    let text = text_of(unsafe { &*string });
    if text.is_empty() {
        return;
    }
    let kept = SYSTEM_TEXT.with(|queue| match queue.try_borrow_mut() {
        Ok(mut queue) if queue.len() < SYSTEM_TEXT_KEPT => {
            queue.push(text);
            true
        }
        _ => false,
    });
    if kept {
        SYSTEM_TEXT_WAKE.with(|wake| {
            if let Ok(wake) = wake.try_borrow() {
                if let Some(wake) = wake.as_ref() {
                    wake();
                }
            }
        });
    }
}

/// The text of what `insertText:` is given: an NSString, or an NSAttributedString's
/// string; empty for anything else.
fn text_of(object: &AnyObject) -> String {
    let attributed = AnyClass::get("NSAttributedString");
    // SAFETY: `isKindOfClass:` (NSObject) takes a class and returns a BOOL, for any
    // object; `string` (NSAttributedString) and `copy` (NSString) return an NSString,
    // retained, each asked only of an object of the class that has it.
    unsafe {
        let is_attributed: bool =
            attributed.is_some_and(|class| msg_send![object, isKindOfClass: class]);
        let plain: Option<Retained<NSString>> = if is_attributed {
            msg_send_id![object, string]
        } else if msg_send![object, isKindOfClass: NSString::class()] {
            msg_send_id![object, copy]
        } else {
            None
        };
        plain.map(|text| text.to_string()).unwrap_or_default()
    }
}

/// Keep the text the system types into `window`'s view with no key press and no marked
/// text (the Character Viewer, Dictation), which winit drops, and call `wake` when there
/// is some ([`take_system_text`]). The view's class is changed once, for every window of
/// it; a later call only replaces `wake`. Whether the view could be changed: false off the
/// main thread, for a handle that is no AppKit view, or for a view whose class does not
/// implement both methods itself.
pub fn keep_system_text(window: &impl HasWindowHandle, wake: impl Fn() + 'static) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return false;
    };
    SYSTEM_TEXT_WAKE.with(|slot| *slot.borrow_mut() = Some(Box::new(wake)));
    if TEXT_INPUT_ORIGINALS.with(Cell::get).is_some() {
        return true;
    }
    // SAFETY: the handle is borrowed from a live window for this call, so its NSView is
    // live; it is only asked for its class.
    let view: &AnyObject = unsafe { appkit.ns_view.cast::<AnyObject>().as_ref() };
    let class = view.class();
    let own = |sel: objc2::runtime::Sel| {
        class
            .instance_methods()
            .iter()
            .find(|method| method.name() == sel)
            .copied()
    };
    let (Some(insert), Some(key_down)) = (
        own(objc2::sel!(insertText:replacementRange:)),
        own(objc2::sel!(keyDown:)),
    ) else {
        return false;
    };
    // SAFETY: both methods are the view class's own (not inherited, so no other class
    // changes). Their implementations are kept first, as the functions of the signatures
    // the selectors have (`v@:@{_NSRange=QQ}` and `v@:@`), and the replacements, of the
    // same signatures, call them; the runtime calls an IMP with exactly the message's
    // arguments. On the main thread, where AppKit sends both messages.
    unsafe {
        let originals = (
            std::mem::transmute::<objc2::runtime::Imp, InsertTextImp>(insert.implementation()),
            std::mem::transmute::<objc2::runtime::Imp, KeyDownImp>(key_down.implementation()),
        );
        TEXT_INPUT_ORIGINALS.with(|slot| slot.set(Some(originals)));
        let _ =
            insert.set_implementation(std::mem::transmute::<InsertTextImp, objc2::runtime::Imp>(
                system_insert_text as InsertTextImp,
            ));
        let _ = key_down.set_implementation(
            std::mem::transmute::<KeyDownImp, objc2::runtime::Imp>(system_key_down as KeyDownImp),
        );
    }
    true
}

/// Insert `text` into `window`'s view as the Character Viewer does: an
/// `insertText:replacementRange:` (NSTextInputClient) with no key press, no marked text
/// and no range, for the windowed tests' `insert` step. Whether the view takes such text;
/// false off the main thread or for a handle that is no AppKit view.
pub fn insert_as_system(window: &impl HasWindowHandle, text: &str) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return false;
    };
    // SAFETY: the handle is borrowed from a live window for this call, so its NSView is
    // live. It is asked whether it answers `insertText:replacementRange:`, and only then
    // sent it, with a live NSString and an NSRange `{NSNotFound, 0}` (no range), as the
    // NSTextInputClient protocol declares it; on the main thread.
    unsafe {
        let view: &AnyObject = appkit.ns_view.cast::<AnyObject>().as_ref();
        let takes: bool = msg_send![
            view,
            respondsToSelector: objc2::sel!(insertText:replacementRange:)
        ];
        if !takes {
            return false;
        }
        let string = NSString::from_str(text);
        // `NSNotFound` is `NSIntegerMax`.
        let none = objc2_foundation::NSRange::new(isize::MAX as usize, 0);
        let _: () = msg_send![view, insertText: &*string, replacementRange: none];
    }
    true
}

// ----- the accessibility API (spec/shell/app.md#R114 to #R119) -------------------------------
//
// The window's view (winit's) is made an accessibility element itself, through the
// setters NSView has for that (no subclass): a text area whose value is the text around
// point, with its selection and insertion point, and two children made with
// NSAccessibilityElement, the mode line and the echo area. Only what changed is set again,
// and VoiceOver is told: the value or the selection changed, the buffer is another (focus
// moved), a message to say. A secret prompt's echo area is a secure text field with no value.

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    // `<AppKit/NSAccessibility.h>`: tell assistive applications about `element`.
    fn NSAccessibilityPostNotification(element: *const AnyObject, notification: *const NSString);
    fn NSAccessibilityPostNotificationWithUserInfo(
        element: *const AnyObject,
        notification: *const NSString,
        user_info: *const AnyObject,
    );
}

/// What one window's view exposes, and its two children.
struct AxView {
    view: objc2::rc::Weak<AnyObject>,
    mode_line: Retained<AnyObject>,
    echo: Retained<AnyObject>,
    last: crate::Accessible,
}

thread_local! {
    static ACCESSIBLE: RefCell<Vec<AxView>> = const { RefCell::new(Vec::new()) };
}

/// Open `url`, an `http:` or `https:` URL, in the application whose bundle identifier is
/// `application`: the owner's `web-browse-with-external-browser`, never a page's doing
/// (spec/web/browser-security.md#R103). `Err` says why nothing was opened. An application
/// that fails to start is macOS's to say.
pub fn open_in_application(url: &str, application: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Err("only http and https pages open in another browser".to_owned());
    }
    let missing = || "macOS offers no way to open it".to_owned();
    let workspace = AnyClass::get("NSWorkspace").ok_or_else(missing)?;
    let options = AnyClass::get("NSWorkspaceOpenConfiguration").ok_or_else(missing)?;
    // SAFETY: AppKit's documented methods with the types it declares. The shared workspace
    // is a singleton; `URLForApplicationWithBundleIdentifier:` returns a URL or nil; the
    // completion handler may be nil.
    unsafe {
        let target =
            NSURL::URLWithString(&NSString::from_str(url)).ok_or("it is not a URL macOS reads")?;
        let shared: Retained<NSObject> = msg_send_id![workspace, sharedWorkspace];
        let found: Option<Retained<NSURL>> = msg_send_id![
            &shared,
            URLForApplicationWithBundleIdentifier: &*NSString::from_str(application)
        ];
        let found = found.ok_or_else(|| format!("no application {application} is installed"))?;
        let configuration: Retained<NSObject> = msg_send_id![options, configuration];
        let urls = NSArray::from_vec(vec![target]);
        let handler: *const AnyObject = std::ptr::null();
        let _: () = msg_send![
            &shared,
            openURLs: &*urls,
            withApplicationAtURL: &*found,
            configuration: &*configuration,
            completionHandler: handler
        ];
    }
    Ok(())
}

/// Whether VoiceOver is on (`NSWorkspace.isVoiceOverEnabled`): what is exposed is kept
/// current only while it is, so that typing costs nothing more otherwise.
pub fn voice_over_on() -> bool {
    let Some(class) = AnyClass::get("NSWorkspace") else {
        return false;
    };
    // SAFETY: `sharedWorkspace` (a class property) and `isVoiceOverEnabled` (a BOOL
    // property, macOS 10.13) take nothing; any thread.
    unsafe {
        let workspace: Option<Retained<AnyObject>> = msg_send_id![class, sharedWorkspace];
        workspace.is_some_and(|workspace| msg_send![&*workspace, isVoiceOverEnabled])
    }
}

/// Post the accessibility notification named `name` (`AXValueChanged`, ...) for `element`.
fn ax_post(element: &AnyObject, name: &str) {
    let name = NSString::from_str(name);
    // SAFETY: a live element and notification name, on the main thread.
    unsafe { NSAccessibilityPostNotification(element, &*name) };
}

/// Have VoiceOver say `text` (`AXAnnouncementRequested`, from `element`).
fn ax_announce(element: &AnyObject, text: &str) {
    let Some(dictionary) = AnyClass::get("NSDictionary") else {
        return;
    };
    let text = NSString::from_str(text);
    let key = NSString::from_str("AXAnnouncementKey");
    let name = NSString::from_str("AXAnnouncementRequested");
    // SAFETY: `dictionaryWithObject:forKey:` takes two live objects and returns an
    // autoreleased dictionary, retained here; the notification is posted with live
    // objects on the main thread.
    unsafe {
        let info: Option<Retained<AnyObject>> =
            msg_send_id![dictionary, dictionaryWithObject: &*text, forKey: &*key];
        if let Some(info) = info {
            NSAccessibilityPostNotificationWithUserInfo(element, &*name, &*info);
        }
    }
}

/// The accessibility properties set as strings.
#[derive(Clone, Copy)]
enum AxProp {
    Value,
    Label,
    Role,
    Subrole,
}

/// Set an accessibility property of `element` to a string, or to nil for `None`.
fn ax_set_string(element: &AnyObject, prop: AxProp, value: Option<&str>) {
    let value = value.map(NSString::from_str);
    let value: Option<&NSString> = value.as_deref();
    // SAFETY: each setter (`setAccessibilityValue:`, `-Label:`, `-Role:`, `-Subrole:`)
    // takes one object or nil, which it copies or retains; `element` is an NSView or an
    // NSAccessibilityElement, which have them; on the main thread.
    unsafe {
        match prop {
            AxProp::Value => {
                let _: () = msg_send![element, setAccessibilityValue: value];
            }
            AxProp::Label => {
                let _: () = msg_send![element, setAccessibilityLabel: value];
            }
            AxProp::Role => {
                let _: () = msg_send![element, setAccessibilityRole: value];
            }
            AxProp::Subrole => {
                let _: () = msg_send![element, setAccessibilitySubrole: value];
            }
        }
    }
}

/// Expose `now` in `window`'s view (spec/shell/app.md#R114): set what changed since the
/// last call for that view and tell assistive applications. Whether it could; false off
/// the main thread or for a handle that is no AppKit view.
pub fn set_accessible(window: &impl HasWindowHandle, now: &crate::Accessible) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return false;
    };
    // SAFETY: the handle is borrowed from a live window for this call, so its NSView is
    // live; retaining it keeps it so while it is used here.
    let Some(view): Option<Retained<AnyObject>> =
        (unsafe { Retained::retain(appkit.ns_view.as_ptr().cast()) })
    else {
        return false;
    };
    ACCESSIBLE.with(|views| {
        let Ok(mut views) = views.try_borrow_mut() else {
            return false;
        };
        views.retain(|ax| ax.view.load().is_some());
        let at = views.iter().position(|ax| {
            ax.view
                .load()
                .is_some_and(|v| Retained::as_ptr(&v) == Retained::as_ptr(&view))
        });
        let at = match at {
            Some(at) => at,
            None => {
                let Some(ax) = ax_view(&view) else {
                    return false;
                };
                views.push(ax);
                views.len() - 1
            }
        };
        ax_update(&view, &mut views[at], now);
        true
    })
}

/// Make `view` a text area with a mode line and an echo area as its children.
fn ax_view(view: &Retained<AnyObject>) -> Option<AxView> {
    let class = AnyClass::get("NSAccessibilityElement")?;
    let role = NSString::from_str("AXStaticText");
    let none = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    // SAFETY: `setAccessibilityElement:` takes a BOOL, `setAccessibilityChildren:` an
    // array of elements; `accessibilityElementWithRole:frame:label:parent:` (macOS 10.10)
    // returns a new element, autoreleased, retained here, for a live role string, a
    // frame, a label and the live parent view. On the main thread.
    unsafe {
        let _: () = msg_send![&**view, setAccessibilityElement: Bool::YES];
        let make = |label: &str| -> Option<Retained<AnyObject>> {
            let label = NSString::from_str(label);
            msg_send_id![
                class,
                accessibilityElementWithRole: &*role,
                frame: none,
                label: &*label,
                parent: &**view
            ]
        };
        let mode_line = make("Mode line")?;
        let echo = make("Echo area")?;
        let children = NSArray::from_vec(vec![mode_line.clone(), echo.clone()]);
        let _: () = msg_send![&**view, setAccessibilityChildren: &*children];
        ax_set_string(view, AxProp::Role, Some("AXTextArea"));
        Some(AxView {
            view: objc2::rc::Weak::from_retained(view),
            mode_line,
            echo,
            last: crate::Accessible::default(),
        })
    }
}

/// Set on `view` and its children what differs between `ax.last` and `now`.
fn ax_update(view: &AnyObject, ax: &mut AxView, now: &crate::Accessible) {
    let last = std::mem::replace(&mut ax.last, now.clone());
    let units = |text: &str| text.encode_utf16().count() as isize;
    if now.label != last.label {
        ax_set_string(view, AxProp::Label, Some(&now.label));
        // Another buffer: focus moved, and VoiceOver says where.
        ax_post(view, "AXFocusedUIElementChanged");
        if !last.label.is_empty() {
            ax_announce(view, &now.label);
        }
    }
    if now.text != last.text {
        ax_set_string(view, AxProp::Value, Some(&now.text));
        let length = units(&now.text);
        let visible = objc2_foundation::NSRange::new(0, length as usize);
        // SAFETY: an NSInteger and an NSRange, to the live view's setters for them, on
        // the main thread.
        unsafe {
            let _: () = msg_send![view, setAccessibilityNumberOfCharacters: length];
            let _: () = msg_send![view, setAccessibilityVisibleCharacterRange: visible];
        }
        ax_post(view, "AXValueChanged");
    }
    if now.selection != last.selection || now.insertion_line != last.insertion_line {
        let selected = objc2_foundation::NSRange::new(now.selection.0, now.selection.1);
        let line = now.insertion_line as isize;
        // SAFETY: an NSRange and an NSInteger, to the live view's setters for them, on the
        // main thread.
        unsafe {
            let _: () = msg_send![view, setAccessibilitySelectedTextRange: selected];
            let _: () = msg_send![view, setAccessibilityInsertionPointLineNumber: line];
        }
        ax_post(view, "AXSelectedTextChanged");
    }
    if now.mode_line != last.mode_line {
        ax_set_string(&ax.mode_line, AxProp::Value, Some(&now.mode_line));
    }
    if now.echo != last.echo || now.echo_secret != last.echo_secret || now.prompt != last.prompt {
        let echo = &*ax.echo;
        if now.echo_secret {
            // As NSSecureTextField: the question is its label, and it has no value.
            ax_set_string(echo, AxProp::Role, Some("AXTextField"));
            ax_set_string(echo, AxProp::Subrole, Some("AXSecureTextField"));
            ax_set_string(echo, AxProp::Value, None);
            ax_set_string(echo, AxProp::Label, Some(&now.echo));
        } else {
            ax_set_string(echo, AxProp::Role, Some("AXStaticText"));
            ax_set_string(echo, AxProp::Subrole, None);
            ax_set_string(echo, AxProp::Label, Some("Echo area"));
            ax_set_string(echo, AxProp::Value, Some(&now.echo));
        }
        // A message is said; a prompt when it opens, not at each key typed into it.
        if !now.echo.is_empty() && (!now.prompt || !last.prompt) {
            ax_announce(view, &now.echo);
        }
    }
    // The two rows at the bottom of the view, the echo area last (the view is not
    // flipped: y grows upward from its bottom edge).
    // SAFETY: `bounds` (NSView) returns an NSRect; `setAccessibilityFrameInParentSpace:`
    // (NSAccessibilityElement) takes one; live objects on the main thread.
    unsafe {
        let bounds: NSRect = msg_send![view, bounds];
        let height = f64::from(now.line_height.max(1));
        let row =
            |y: f64| NSRect::new(NSPoint::new(0.0, y), NSSize::new(bounds.size.width, height));
        let _: () = msg_send![&*ax.echo, setAccessibilityFrameInParentSpace: row(0.0)];
        let _: () = msg_send![&*ax.mode_line, setAccessibilityFrameInParentSpace: row(height)];
    }
}

/// The text kept by [`keep_system_text`] since the last call, oldest first.
pub fn take_system_text() -> Vec<String> {
    SYSTEM_TEXT.with(|queue| {
        queue
            .try_borrow_mut()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    })
}

// ----- quits macOS asks for (spec/shell/app#R106) --------------------------------------------

/// `NSTerminateNow` and `NSTerminateLater` of `NSApplicationTerminateReply`.
const TERMINATE_NOW: usize = 1;
const TERMINATE_LATER: usize = 2;

thread_local! {
    /// What `applicationShouldTerminate:` calls: set on the main thread, where AppKit calls
    /// the delegate.
    static SYSTEM_QUIT: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// `-[NSApplicationDelegate applicationShouldTerminate:]`, added to winit's delegate: a
/// log out, a restart, the Dock's Quit and `terminate:` from anywhere come here before
/// AppKit ends the process. With a handler it answers `NSTerminateLater` and the shell
/// replies once edom's quit has run ([`reply_system_quit`]); without, `NSTerminateNow`.
extern "C" fn should_terminate(
    _this: *mut AnyObject,
    _cmd: objc2::runtime::Sel,
    _sender: *mut AnyObject,
) -> usize {
    // AppKit's callbacks cannot unwind: a panic of the handler is caught here, and the
    // quit then goes on as before edom handled it.
    let handled = std::panic::catch_unwind(|| {
        SYSTEM_QUIT.with(|slot| match slot.try_borrow() {
            Ok(slot) => match slot.as_ref() {
                Some(handler) => {
                    handler();
                    true
                }
                None => false,
            },
            Err(_) => false,
        })
    });
    match handled {
        Ok(true) => TERMINATE_LATER,
        _ => TERMINATE_NOW,
    }
}

/// Have `handler` called, on the main thread, when macOS asks the application to quit
/// (`applicationShouldTerminate:`), rather than AppKit ending the process once
/// `applicationWillTerminate:` returns (spec/shell/app#R106). The shell then runs its
/// quit and answers with [`reply_system_quit`]. Call it once the event loop exists (its
/// delegate is the application's), on the main thread; whether it was installed.
pub fn on_system_quit(handler: impl Fn() + 'static) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: `delegate` takes nothing and returns the application's delegate or nil,
    // retained for us; on the main thread (`mtm`).
    let delegate: Option<Retained<AnyObject>> = unsafe { msg_send_id![&app, delegate] };
    let Some(delegate) = delegate else {
        return false;
    };
    let class: *const AnyClass = delegate.class();
    type Imp = extern "C" fn(*mut AnyObject, objc2::runtime::Sel, *mut AnyObject) -> usize;
    // SAFETY: `class_addMethod` adds a method to a class that exists for the program (the
    // delegate's own), for a selector of the delegate protocol, with an implementation of
    // the signature its type encoding states: `Q@:@` is NSUInteger returned, self, _cmd and
    // one object argument, as `applicationShouldTerminate:` is declared. The function
    // pointer is cast to the untyped `IMP` the runtime takes, which calls it with exactly
    // those arguments. It does not replace a method the class has already (it returns NO).
    let added = unsafe {
        let imp: objc2::ffi::IMP = Some(std::mem::transmute::<Imp, unsafe extern "C" fn()>(
            should_terminate as Imp,
        ));
        objc2::ffi::class_addMethod(
            class.cast_mut().cast(),
            objc2::sel!(applicationShouldTerminate:).as_ptr(),
            imp,
            c"Q@:@".as_ptr(),
        )
    };
    if !Bool::from_raw(added).as_bool() {
        return false;
    }
    SYSTEM_QUIT.with(|slot| *slot.borrow_mut() = Some(Box::new(handler)));
    true
}

/// Answer the question [`on_system_quit`]'s handler left open: `quit` lets AppKit go on
/// ending the process (once `applicationWillTerminate:` returns), `false` stops it (macOS
/// then says edom stopped the log out). The answer is given from the run loop, outside
/// whatever handler of the event loop calls this: AppKit calls the delegate back at once,
/// and winit's handler cannot be entered twice. Does nothing off the main thread.
pub fn reply_system_quit(quit: bool) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    let reply = RcBlock::new(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            // SAFETY: `replyToApplicationShouldTerminate:` takes a BOOL, on the main
            // thread, after `applicationShouldTerminate:` answered NSTerminateLater.
            unsafe {
                let _: () = msg_send![&app, replyToApplicationShouldTerminate: Bool::new(quit)];
            }
        }
    });
    // SAFETY: the main run loop lives for the program; `performInModes:block:` copies the
    // block and runs it once on the main thread in any of the modes given. The common
    // modes include the modal panel mode AppKit runs while a terminate is pending.
    unsafe {
        let modes = NSArray::from_vec(vec![NSString::from_str("kCFRunLoopCommonModes")]);
        objc2_foundation::NSRunLoop::mainRunLoop().performInModes_block(&modes, &reply);
    }
}

// ----- what the window server and the workspace see of a process (WV-0058) ---------------

/// A window of a process as the window server lists it (`CGWindowListCopyWindowInfo`):
/// what the windowed tests check to know that an invisible run shows nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerWindow {
    /// The window server's number for it.
    pub number: i64,
    /// Its level: 0 for a normal window.
    pub layer: i64,
    /// Whether it is on the screen (`kCGWindowIsOnscreen`): ordered in, on this Space.
    pub onscreen: bool,
    /// Its opacity, 0 to 1.
    pub alpha: f64,
    /// Where it is, in points: x, y, width, height.
    pub bounds: [f64; 4],
}

/// How the system sees a running application (`NSRunningApplication`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppState {
    /// It is the frontmost application, the one that has the keyboard.
    pub active: bool,
    /// Its activation policy: 0 regular (in the Dock), 1 accessory, 2 prohibited.
    pub policy: isize,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const c_void;
}

/// `kCGWindowListOptionAll`: every window, on the screen or not.
const WINDOW_LIST_ALL: u32 = 0;

/// Every window of process `pid` that the window server has, on the screen or not. Any
/// thread. Needs no permission: the list of windows is public, their titles are not asked.
pub fn windows_of_process(pid: i32) -> Vec<ServerWindow> {
    // SAFETY: Called with the option for all windows and no window to be relative to; it
    // returns a new CFArray (or NULL) that we own and release below.
    let list = unsafe { CGWindowListCopyWindowInfo(WINDOW_LIST_ALL, 0) };
    if list.is_null() {
        return Vec::new();
    }
    let number_of = |dict: &AnyObject, key: &str| -> Option<&AnyObject> {
        let key = NSString::from_str(key);
        // SAFETY: `dict` is a CFDictionary, toll-free bridged to NSDictionary;
        // `objectForKey:` returns a borrowed object (or nil) that lives as long as the
        // dictionary, which outlives this use.
        let value: *mut AnyObject = unsafe { msg_send![dict, objectForKey: &*key] };
        // SAFETY: Non-null values are live objects owned by the dictionary.
        unsafe { value.as_ref() }
    };
    let as_f64 = |value: Option<&AnyObject>| -> f64 {
        // SAFETY: The window server's numbers are NSNumbers (CFNumber, CFBoolean), which
        // answer `doubleValue`.
        value.map_or(0.0, |value| unsafe { msg_send![value, doubleValue] })
    };
    let mut windows = Vec::new();
    // SAFETY: `list` is a live CFArray from above.
    let count = unsafe { CFArrayGetCount(list) };
    for index in 0..count {
        // SAFETY: `index` is in range; the value is a CFDictionary owned by the array.
        let dict = unsafe { CFArrayGetValueAtIndex(list, index) } as *const AnyObject;
        // SAFETY: A live dictionary, as above.
        let Some(dict) = (unsafe { dict.as_ref() }) else {
            continue;
        };
        if as_f64(number_of(dict, "kCGWindowOwnerPID")) as i64 != i64::from(pid) {
            continue;
        }
        let bounds = number_of(dict, "kCGWindowBounds");
        let bound = |key: &str| bounds.map_or(0.0, |bounds| as_f64(number_of(bounds, key)));
        windows.push(ServerWindow {
            number: as_f64(number_of(dict, "kCGWindowNumber")) as i64,
            layer: as_f64(number_of(dict, "kCGWindowLayer")) as i64,
            onscreen: as_f64(number_of(dict, "kCGWindowIsOnscreen")) != 0.0,
            alpha: as_f64(number_of(dict, "kCGWindowAlpha")),
            bounds: [bound("X"), bound("Y"), bound("Width"), bound("Height")],
        });
    }
    // SAFETY: We own the array (a Copy function made it); nothing borrowed from it is kept.
    unsafe { CFRelease(list) };
    windows
}

/// How the system sees the application of process `pid`, or `None` if it is not one (it
/// has not launched as an application yet, or has ended). Any thread.
pub fn application_state(pid: i32) -> Option<AppState> {
    // SAFETY: `+[NSRunningApplication runningApplicationWithProcessIdentifier:]` takes a
    // `pid_t` (i32) and returns an application or nil; the class is thread-safe. (The
    // generated binding needs the crate's `libc` feature, which is not on.)
    let app: Option<Retained<objc2_app_kit::NSRunningApplication>> = unsafe {
        msg_send_id![
            objc2_app_kit::NSRunningApplication::class(),
            runningApplicationWithProcessIdentifier: pid
        ]
    };
    let app = app?;
    // SAFETY: Property reads of a live NSRunningApplication.
    let (active, policy) = unsafe { (app.isActive(), app.activationPolicy()) };
    Some(AppState {
        active,
        policy: policy.0,
    })
}

/// What makes process `pid` seen by whoever works on the Mac, if anything (WV-0058): one
/// of its `windows` (what [`windows_of_process`] says of it) on the screen, it being the
/// active application, or an activation policy other than prohibited once it has a window.
/// Before winit sets the policy, a process that has just made its NSApplication is regular
/// for a moment, which is why the policy counts only once a window exists.
pub fn visibility_problem(pid: i32, windows: &[ServerWindow]) -> Option<String> {
    if let Some(window) = windows.iter().find(|window| window.onscreen) {
        return Some(format!("window on the screen: {window:?}"));
    }
    let state = application_state(pid)?;
    if state.active {
        return Some(format!("the application is active: {state:?}"));
    }
    if !windows.is_empty() && state.policy != 2 {
        return Some(format!(
            "the application has a window and the activation policy {} (2 is prohibited)",
            state.policy
        ));
    }
    None
}

impl Drop for WebViews {
    fn drop(&mut self) {
        self.close_extension_popup();
        self.refuse_extension_requests();
        let views: Vec<ViewId> = self.views.keys().copied().collect();
        for view in views {
            self.destroy(view);
        }
        let pdfs: Vec<ViewId> = self.pdfs.keys().copied().collect();
        for view in pdfs {
            self.pdf_close(view);
        }
        if let Some(monitor) = self.pdf_monitor.take() {
            // SAFETY: as below, for the monitor of clicks on PDF views.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        if let Some(monitor) = self.monitor.take() {
            // SAFETY: `monitor` is the object `addLocalMonitor...` returned, removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        if let Some(monitor) = self.nav_monitor.take() {
            // SAFETY: as above, for the side buttons' monitor.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        if let Some(monitor) = self.click_monitor.take() {
            // SAFETY: as above, for the monitor of left clicks.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

/// The id of the web view that `responder` is or is inside of.
fn focused_view(views: &HashMap<ViewId, View>, responder: &AnyObject) -> Option<ViewId> {
    let tag = web_view_tag(responder)?;
    views.contains_key(&tag).then_some(tag)
}

/// If `responder` is a web view of ours or a view inside one, which. A web view carries
/// its id in its `identifier` ([`WebViews::create`] sets it), so that the key monitor,
/// which cannot borrow the `WebViews`, can tell from the view alone.
fn web_view_tag(responder: &AnyObject) -> Option<ViewId> {
    // SAFETY: `isKindOfClass:` is valid for any object and returns a BOOL.
    let is_view: bool = unsafe { msg_send![responder, isKindOfClass: NSView::class()] };
    if !is_view {
        return None;
    }
    // SAFETY: Just checked to be an `NSView`; the reference does not outlive `responder`.
    let mut view: Retained<NSView> =
        unsafe { (*(responder as *const AnyObject).cast::<NSView>()).retain() };
    loop {
        // SAFETY: `isKindOfClass:` as above.
        let is_web: bool = unsafe { msg_send![&*view, isKindOfClass: WKWebView::class()] };
        if is_web {
            // SAFETY: `identifier` is an NSUserInterfaceItemIdentification property every
            // NSView has; it returns an NSString or nil.
            let identifier: Option<Retained<NSString>> =
                unsafe { msg_send_id![&*view, identifier] };
            return identifier?.to_string().strip_prefix(TAG)?.parse().ok();
        }
        // SAFETY: A property read of a live view.
        view = unsafe { view.superview() }?;
    }
}

/// The web view with id `view` among the subviews of `host` and their subviews (a web
/// view is in a clip view of its own).
fn subview_with_tag(host: &NSView, view: ViewId) -> Option<Retained<NSView>> {
    // SAFETY: Property reads of live views.
    let subviews = unsafe { host.subviews() };
    subviews.iter().find_map(|subview| {
        if web_view_tag(subview) == Some(view) {
            return Some(subview.retain());
        }
        // SAFETY: As above.
        let inner = unsafe { subview.subviews() };
        inner
            .iter()
            .find(|inner| web_view_tag(inner) == Some(view))
            .map(|inner| inner.retain())
    })
}

/// `image` as the bytes of a PNG file.
fn png_of(image: &NSImage) -> Option<Vec<u8>> {
    // SAFETY: Generated bindings on live objects; each step returns nil on failure,
    // which ends the chain.
    unsafe {
        let tiff = image.TIFFRepresentation()?;
        let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
        let png = bitmap
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?;
        Some(png.bytes().to_vec())
    }
}

// ----- content rule lists ------------------------------------------------------------------

/// WebKit's answer about one rule list of a set.
struct RuleArrival {
    /// Which call of [`WebViews::set_rule_lists`] asked.
    generation: u64,
    /// Which list of that call.
    index: usize,
    /// The compiled list, or `None` if there is none.
    list: Option<Retained<WKContentRuleList>>,
}

/// The content rule lists of a window's web views.
#[derive(Default)]
struct Rules {
    /// The directory of the store compiled lists are kept in. `None`: WebKit's default
    /// store for the application.
    store: Option<PathBuf>,
    /// Counts the sets asked for: answers about an earlier set are dropped.
    generation: u64,
    /// The set asked for: each list once WebKit has answered about it.
    wanted: Vec<Option<Option<Retained<WKContentRuleList>>>>,
    /// The ids of the set asked for, and what other ids of ours start with: lists in the
    /// store that start so and are not in the set are removed once the set is in force.
    ids: Vec<String>,
    prune: String,
    /// The lists in force: attached to every view that is not exempt.
    attached: Vec<Retained<WKContentRuleList>>,
    /// The views that get no lists.
    exempt: std::collections::HashSet<ViewId>,
    /// The local network rule list ([`crate::guard`]): every view gets it, exempt or not.
    guard: Option<Retained<WKContentRuleList>>,
    /// Whether it was asked for, and whether WebKit has answered.
    guard_asked: bool,
    guard_done: bool,
    /// Why the list could not be made: then only local pages load (R164).
    guard_failed: Option<String>,
    /// Loads that wait for it: no page loads before the list is in force.
    guard_waiting: Vec<(ViewId, String)>,
    /// How lists are compiled out of this process, and where its results arrive.
    compiler: Option<RuleCompiler>,
    compiled: Option<std::sync::mpsc::Receiver<RuleCompiled>>,
}

/// A program that compiles one rule list into a store ([`compile_rule_list`]) and exits,
/// run so that this process does not compile. WebKit parses a list's JSON on the main
/// thread of the process that asks for the compilation, before its compile queue gets
/// it: some 4 microseconds a rule, 200 ms for a list of 50,000 rules.
#[derive(Clone)]
struct RuleCompiler {
    program: PathBuf,
    /// Arguments before the store's directory and the list's identifier.
    args: Vec<String>,
    /// Wakes the main thread; callable from any thread.
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
    done: std::sync::mpsc::Sender<RuleCompiled>,
}

/// The compiler program has ended for one list.
struct RuleCompiled {
    generation: u64,
    index: usize,
    id: String,
    result: Result<(), String>,
    started: std::time::Instant,
}

/// Run the compiler program for one list and wait for it. Called on a thread of its own.
fn run_rule_compiler(
    compiler: &RuleCompiler,
    store: Option<&Path>,
    id: &str,
    json: &str,
) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(&compiler.program)
        .args(&compiler.args)
        .arg(store.map_or_else(|| "-".into(), |dir| dir.as_os_str().to_owned()))
        .arg(id)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{}: {error}", compiler.program.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // If the program ends early its exit status says why.
        let _ = stdin.write_all(json.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if said.is_empty() {
            format!("the rule compiler ended with {}", output.status)
        } else {
            said
        })
    }
}

/// Compile rule-list JSON into the store in `dir` (WebKit's default store for the
/// application if `None`) under `id`, in this process, and wait until WebKit is done.
/// This is what the program given to [`WebViews::set_rule_compiler`] does. It must be
/// called on the main thread, and it runs the main run loop while it waits.
pub fn compile_rule_list(dir: Option<&Path>, id: &str, json: &str) -> Result<(), String> {
    if MainThreadMarker::new().is_none() {
        return Err("rule lists are compiled on the main thread".to_owned());
    }
    // SAFETY: Generated bindings on the main thread (just checked), with live strings.
    let store = unsafe {
        match dir {
            Some(dir) => {
                let _ = std::fs::create_dir_all(dir);
                let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
                WKContentRuleListStore::storeWithURL(Some(&url))
            }
            None => WKContentRuleListStore::defaultStore(),
        }
    }
    .ok_or("WebKit has no content rule list store here")?;
    let outcome: Rc<RefCell<Option<Result<(), String>>>> = Rc::default();
    let answer = outcome.clone();
    let compiled = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        *answer.borrow_mut() = Some(if list.is_null() {
            Err(rule_list_error(error))
        } else {
            Ok(())
        });
    });
    // SAFETY: Generated bindings with a live store, strings and block. WebKit copies the
    // block and calls it once on the main thread, which the run loop below serves; no
    // borrow of `outcome` is held while the loop runs.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str(id)),
            Some(&NSString::from_str(json)),
            Some(&compiled),
        );
        let run_loop = objc2_foundation::NSRunLoop::mainRunLoop();
        let started = std::time::Instant::now();
        loop {
            if let Some(result) = outcome.borrow_mut().take() {
                return result;
            }
            if started.elapsed() > std::time::Duration::from_secs(600) {
                return Err("WebKit did not finish compiling in ten minutes".to_owned());
            }
            run_loop.runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(
                0.02,
            ));
        }
    }
}

/// What WebKit says about why a rule list was refused. The reason is in the error's help
/// anchor; the description only names the error's number.
fn rule_list_error(error: *mut NSError) -> String {
    // SAFETY: WebKit passes a live error or nil for the duration of the completion
    // handler; `as_ref` checks for nil. `helpAnchor` is a property of every NSError that
    // returns an NSString or nil, and `localizedDescription` a property read.
    unsafe {
        let Some(error) = error.as_ref() else {
            return "WebKit gave no rule list and no reason".to_owned();
        };
        let anchor: Option<Retained<NSString>> = msg_send_id![error, helpAnchor];
        match anchor {
            Some(anchor) => anchor.to_string(),
            None => error.localizedDescription().to_string(),
        }
    }
}

impl Shared {
    fn rule_list_arrived(
        &self,
        arrival: RuleArrival,
        id: &str,
        result: Result<bool, String>,
        took: std::time::Duration,
    ) {
        self.rules_arrived.borrow_mut().push(arrival);
        self.push(Event::RuleList {
            id: id.to_owned(),
            result,
            took,
        });
    }
}

impl WebViews {
    /// Keep compiled rule lists in `dir` instead of WebKit's default store for the
    /// application. Call it before the first [`WebViews::set_rule_lists`].
    pub fn set_rule_store(&mut self, dir: Option<&Path>) {
        self.rules.store = dir.map(Path::to_owned);
    }

    /// Compile rule lists by running `program` with `args`, the store's directory (`-`
    /// for WebKit's default store) and the list's identifier as arguments and the JSON on
    /// its standard input, once for each list the store does not have. The program
    /// calls [`compile_rule_list`] and exits with status 0 if that worked; what it
    /// writes to standard error is the reason if not. `wake` is called, from another
    /// thread, when a program has ended; it should arrange for
    /// [`WebViews::take_events`] to be called soon. Without a compiler, lists are
    /// compiled in this process, which holds up its main thread while WebKit parses them.
    pub fn set_rule_compiler(
        &mut self,
        program: PathBuf,
        args: Vec<String>,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        let (done, compiled) = std::sync::mpsc::channel();
        self.rules.compiler = Some(RuleCompiler {
            program,
            args,
            wake: std::sync::Arc::new(wake),
            done,
        });
        self.rules.compiled = Some(compiled);
    }

    fn rule_store(&self) -> Option<Retained<WKContentRuleListStore>> {
        // SAFETY: Generated bindings on the main thread. `fileURLWithPath:` takes any
        // string; both class methods return a store or nil.
        unsafe {
            match &self.rules.store {
                Some(dir) => {
                    let _ = std::fs::create_dir_all(dir);
                    let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
                    WKContentRuleListStore::storeWithURL(Some(&url))
                }
                None => WKContentRuleListStore::defaultStore(),
            }
        }
    }

    /// Make these the content rule lists of every view, those there are and those made
    /// later, except the views exempted with [`WebViews::set_blocking`]. Each list is an
    /// identifier and rule-list JSON. A list the store already has under its identifier is
    /// not compiled again; a list with empty JSON is only looked up. Returns at once:
    /// WebKit compiles on a queue of its own and answers on the main thread, and each
    /// answer is reported as an [`Event::RuleList`]. The views keep the lists they had
    /// until WebKit has answered about all of the new ones. An empty set takes the rules
    /// away now. Lists in the store whose identifiers start with `prune` and are not in
    /// the set are removed when the set is in force.
    pub fn set_rule_lists(&mut self, lists: Vec<(String, String)>, prune: &str) {
        self.rules.generation += 1;
        let generation = self.rules.generation;
        self.rules.wanted = lists.iter().map(|_| None).collect();
        self.rules.ids = lists.iter().map(|(id, _)| id.clone()).collect();
        prune.clone_into(&mut self.rules.prune);
        if lists.is_empty() {
            self.rules.attached.clear();
            self.reattach_rule_lists();
            self.prune_rule_store();
            return;
        }
        let Some(store) = self.rule_store() else {
            for (index, (id, _)) in lists.into_iter().enumerate() {
                self.shared.rule_list_arrived(
                    RuleArrival {
                        generation,
                        index,
                        list: None,
                    },
                    &id,
                    Err("WebKit has no content rule list store here".to_owned()),
                    std::time::Duration::ZERO,
                );
            }
            return;
        };
        for (index, (id, json)) in lists.into_iter().enumerate() {
            let json = std::sync::Arc::new(json);
            let out_of_process = self.rules.compiler.clone();
            let store_dir = self.rules.store.clone();
            let started = std::time::Instant::now();
            let trace = std::env::var_os("EDOM_WEB_TRACE").is_some();
            let shared = self.shared.clone();
            let compiler = store.clone();
            let name = NSString::from_str(&id);
            let looked_up = RcBlock::new(move |list: *mut WKContentRuleList, _: *mut NSError| {
                // SAFETY: WebKit passes a live rule list or nil, valid for the call;
                // `retain` checks for nil and keeps the list alive past the call.
                if let Some(list) = unsafe { Retained::retain(list) } {
                    shared.rule_list_arrived(
                        RuleArrival {
                            generation,
                            index,
                            list: Some(list),
                        },
                        &id,
                        Ok(true),
                        started.elapsed(),
                    );
                    return;
                }
                if json.is_empty() {
                    shared.rule_list_arrived(
                        RuleArrival {
                            generation,
                            index,
                            list: None,
                        },
                        &id,
                        Err("not compiled yet".to_owned()),
                        started.elapsed(),
                    );
                    return;
                }
                if let Some(compiler) = out_of_process.clone() {
                    // Another process compiles; this one looks the list up again when
                    // that process has ended ([`WebViews::adopt_rule_lists`]).
                    let (id, json, store_dir) = (id.clone(), json.clone(), store_dir.clone());
                    let spawned = std::thread::Builder::new()
                        .name("edom-rule-compiler".to_owned())
                        .spawn(move || {
                            let result =
                                run_rule_compiler(&compiler, store_dir.as_deref(), &id, &json);
                            let _ = compiler.done.send(RuleCompiled {
                                generation,
                                index,
                                id,
                                result,
                                started,
                            });
                            (compiler.wake)();
                        });
                    if spawned.is_ok() {
                        return;
                    }
                }
                let shared = shared.clone();
                let id_done = id.clone();
                let compiled =
                    RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
                        // SAFETY: As above: a live rule list or nil.
                        let list = unsafe { Retained::retain(list) };
                        let result = match &list {
                            Some(_) => Ok(false),
                            None => Err(rule_list_error(error)),
                        };
                        shared.rule_list_arrived(
                            RuleArrival {
                                generation,
                                index,
                                list,
                            },
                            &id_done,
                            result,
                            started.elapsed(),
                        );
                    });
                // Handing the rules over is the one part of compiling that happens on
                // the main thread: the JSON is copied into a string of WebKit's.
                let handing_over = std::time::Instant::now();
                // SAFETY: Generated binding, called on the main thread (WebKit calls
                // completion handlers there) on a store this block keeps alive, with
                // live strings. WebKit copies the strings and the block, compiles on a
                // queue of its own and calls the block once on the main thread.
                unsafe {
                    compiler
                        .compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                            Some(&NSString::from_str(&id)),
                            Some(&NSString::from_str(&json)),
                            Some(&compiled),
                        );
                }
                if trace {
                    edom_protocol::say!(
                        "web: rule list {id}: {} bytes handed to WebKit in {} us on the main thread",
                        json.len(),
                        handing_over.elapsed().as_micros()
                    );
                }
            });
            // SAFETY: Generated binding with a live store and string. WebKit copies the
            // block and calls it once, later, on the main thread.
            unsafe {
                store.lookUpContentRuleListForIdentifier_completionHandler(
                    Some(&name),
                    Some(&looked_up),
                );
            }
        }
    }

    /// The certificates the owner pinned for local hosts of `profile`, as (host, SHA-256
    /// in hex) pairs (SEC-0076): a server of such a host that presents one is trusted,
    /// whatever WebKit makes of its chain. Replaces what the profile had.
    pub fn set_certificate_pins(&mut self, profile: &str, pins: Vec<(String, String)>) {
        let mut all = self.shared.cert_pins.borrow_mut();
        all.retain(|(of, _), _| of != profile);
        for (host, fingerprint) in pins {
            all.insert((profile.to_owned(), host.to_ascii_lowercase()), fingerprint);
        }
    }

    /// Whether web view `view` gets the content rule lists (it does unless told
    /// otherwise). The change applies to what the view loads from now on.
    pub fn set_blocking(&mut self, view: ViewId, on: bool) {
        let changed = if on {
            self.rules.exempt.remove(&view)
        } else {
            self.rules.exempt.insert(view)
        };
        if changed {
            self.detach_rule_lists(view);
            self.attach_rule_lists(view);
        }
    }

    /// Whether web view `view` gets the content rule lists, and how many are in force.
    pub fn blocking(&self, view: ViewId) -> (bool, usize) {
        (
            !self.rules.exempt.contains(&view),
            self.rules.attached.len(),
        )
    }

    fn detach_rule_lists(&self, view: ViewId) {
        if let Some(found) = self.views.get(&view) {
            // SAFETY: Generated bindings on a live view. A view's configuration is a
            // copy that shares the view's content controller.
            unsafe {
                found
                    .web_view
                    .configuration()
                    .userContentController()
                    .removeAllContentRuleLists();
            }
        }
    }

    /// Give `view` the local network list and the lists in force, unless it is exempt from
    /// the latter. It has none before.
    fn attach_rule_lists(&self, view: ViewId) {
        if let (Some(found), Some(guard)) = (self.views.get(&view), &self.rules.guard) {
            // SAFETY: Generated bindings on a live view and a live rule list; the content
            // controller retains the list it is given.
            unsafe {
                found
                    .web_view
                    .configuration()
                    .userContentController()
                    .addContentRuleList(guard);
            }
        }
        if self.rules.exempt.contains(&view) {
            return;
        }
        if let Some(found) = self.views.get(&view) {
            // SAFETY: Generated bindings on a live view and live rule lists; the
            // content controller retains the lists it is given.
            unsafe {
                let controller = found.web_view.configuration().userContentController();
                for list in &self.rules.attached {
                    controller.addContentRuleList(list);
                }
            }
        }
    }

    fn reattach_rule_lists(&self) {
        for view in self.views.keys() {
            self.detach_rule_lists(*view);
            self.attach_rule_lists(*view);
        }
    }

    /// Ask WebKit for the local network rule list ([`crate::guard`]): the compiled one in
    /// the store under its id, else compiled now (it is small). It is attached to every
    /// view when it arrives; until then, for the first moments of a run, views have none.
    fn ask_for_guard(&mut self) {
        if self.rules.guard_asked {
            return;
        }
        self.rules.guard_asked = true;
        let Some(store) = self.rule_store() else {
            edom_protocol::say!(
                "edom-webview: no rule list store: only local pages load in this run"
            );
            // Fail closed (R164): no public page loads without the guard.
            self.rules.guard_done = true;
            self.rules.guard_failed = Some("there is no rule list store".to_owned());
            return;
        };
        let id = crate::guard::local_network_rules_id();
        let shared = self.shared.clone();
        let compiler = store.clone();
        let name = NSString::from_str(&id);
        let looked_up = RcBlock::new(move |list: *mut WKContentRuleList, _: *mut NSError| {
            // SAFETY: WebKit passes a live rule list or nil, valid for the call; `retain`
            // checks for nil and keeps the list alive past the call.
            if let Some(list) = unsafe { Retained::retain(list) } {
                *shared.guard_arrived.borrow_mut() = Some(Some(list));
                (shared.wake)();
                return;
            }
            let shared = shared.clone();
            let compiled =
                RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
                    // SAFETY: As above: a live rule list or nil.
                    match unsafe { Retained::retain(list) } {
                        Some(list) => *shared.guard_arrived.borrow_mut() = Some(Some(list)),
                        None => {
                            edom_protocol::say!(
                                "edom-webview: the local network rule list was refused: {}",
                                rule_list_error(error)
                            );
                            *shared.guard_arrived.borrow_mut() = Some(None);
                        }
                    }
                    (shared.wake)();
                });
            let json = crate::guard::local_network_rules();
            // SAFETY: Generated binding on the main thread with a store this block keeps
            // alive and live strings. WebKit copies them and the block, and calls the
            // block once on the main thread.
            unsafe {
                compiler
                    .compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                        Some(&NSString::from_str(&crate::guard::local_network_rules_id())),
                        Some(&NSString::from_str(&json)),
                        Some(&compiled),
                    );
            }
        });
        // SAFETY: Generated binding with a live store and string. WebKit copies the block
        // and calls it once, later, on the main thread.
        unsafe {
            store.lookUpContentRuleListForIdentifier_completionHandler(
                Some(&name),
                Some(&looked_up),
            );
        }
    }

    /// The local network rule list arrived: every view gets it, and what waited for it
    /// loads. If WebKit refused it, what waited loads without it (said on stderr).
    fn adopt_guard(&mut self) {
        let Some(guard) = self.shared.guard_arrived.borrow_mut().take() else {
            return;
        };
        self.rules.guard_done = true;
        match guard {
            Some(guard) => {
                self.rules.guard = Some(guard);
                self.reattach_rule_lists();
            }
            // Fail closed (R164): what waited loads only if it is a local page.
            None => self.rules.guard_failed = Some("WebKit refused its rule list".to_owned()),
        }
        for (view, url) in std::mem::take(&mut self.rules.guard_waiting) {
            self.load(view, &url);
        }
    }

    /// Whether `view` must wait for the local network rule list before loading `url`; if
    /// so it is kept to load then. Asked for at the first load.
    fn hold_for_guard(&mut self, view: ViewId, url: &str) -> bool {
        self.ask_for_guard();
        if self.rules.guard_done {
            return false;
        }
        self.rules
            .guard_waiting
            .retain(|(waiting, _)| *waiting != view);
        self.rules.guard_waiting.push((view, url.to_owned()));
        true
    }

    /// Take WebKit's answers about the set asked for and, once it has answered about
    /// every list, put the set in force.
    fn adopt_rule_lists(&mut self) {
        self.look_up_compiled_rule_lists();
        let arrived = std::mem::take(&mut *self.shared.rules_arrived.borrow_mut());
        let mut any = false;
        for arrival in arrived {
            if arrival.generation != self.rules.generation {
                continue;
            }
            if let Some(slot) = self.rules.wanted.get_mut(arrival.index) {
                *slot = Some(arrival.list);
                any = true;
            }
        }
        if !any || self.rules.wanted.iter().any(Option::is_none) {
            return;
        }
        self.rules.attached = std::mem::take(&mut self.rules.wanted)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        self.reattach_rule_lists();
        self.prune_rule_store();
    }

    /// For each list the compiler program has finished: look it up in the store, where
    /// it now is, or report why it is not.
    fn look_up_compiled_rule_lists(&mut self) {
        let done: Vec<RuleCompiled> = match &self.rules.compiled {
            Some(compiled) => compiled.try_iter().collect(),
            None => return,
        };
        for compiled in done {
            let RuleCompiled {
                generation,
                index,
                id,
                result,
                started,
            } = compiled;
            if generation != self.rules.generation {
                continue;
            }
            let store = match (result, self.rule_store()) {
                (Ok(()), Some(store)) => store,
                (result, _) => {
                    let reason = result
                        .err()
                        .unwrap_or_else(|| "WebKit has no content rule list store here".to_owned());
                    self.shared.rule_list_arrived(
                        RuleArrival {
                            generation,
                            index,
                            list: None,
                        },
                        &id,
                        Err(reason),
                        started.elapsed(),
                    );
                    continue;
                }
            };
            let shared = self.shared.clone();
            let name = NSString::from_str(&id);
            let looked_up = RcBlock::new(move |list: *mut WKContentRuleList, _: *mut NSError| {
                // SAFETY: WebKit passes a live rule list or nil, valid for the call;
                // `retain` checks for nil and keeps the list alive past the call.
                let list = unsafe { Retained::retain(list) };
                let result = match &list {
                    Some(_) => Ok(false),
                    None => Err("compiled, but WebKit does not find the list".to_owned()),
                };
                shared.rule_list_arrived(
                    RuleArrival {
                        generation,
                        index,
                        list,
                    },
                    &id,
                    result,
                    started.elapsed(),
                );
            });
            // SAFETY: Generated binding with a live store and string. WebKit copies the
            // block and calls it once, later, on the main thread.
            unsafe {
                store.lookUpContentRuleListForIdentifier_completionHandler(
                    Some(&name),
                    Some(&looked_up),
                );
            }
        }
    }

    /// Remove from the store the lists of ours that are not in the set asked for.
    fn prune_rule_store(&self) {
        if self.rules.prune.is_empty() {
            return;
        }
        let Some(store) = self.rule_store() else {
            return;
        };
        let keep = self.rules.ids.clone();
        let prefix = self.rules.prune.clone();
        let remover = store.clone();
        let listed = RcBlock::new(move |ids: *mut objc2_foundation::NSArray<NSString>| {
            // SAFETY: WebKit passes a live array of strings or nil, valid for the call.
            let Some(ids) = (unsafe { ids.as_ref() }) else {
                return;
            };
            for id in ids {
                let name = id.to_string();
                if !name.starts_with(&prefix) || keep.contains(&name) {
                    continue;
                }
                let done = RcBlock::new(|_: *mut NSError| {});
                // SAFETY: Generated binding on a store this block keeps alive, with a
                // live string. WebKit copies the block. A view that still has the list
                // keeps what it has: the list's file is unlinked, not unmapped.
                unsafe {
                    remover.removeContentRuleListForIdentifier_completionHandler(
                        Some(id),
                        Some(&done),
                    );
                }
            }
        });
        // SAFETY: Generated binding with a live store. WebKit copies the block and calls
        // it once, later, on the main thread.
        unsafe { store.getAvailableContentRuleListIdentifiers(Some(&listed)) };
    }
}

/// Whether the main thread's run loop is in AppKit's event-tracking mode: AppKit is running
/// a loop of its own inside an event handler, as it does while it follows a swipe between
/// pages, a drag or a live resize. Work done on the main thread then delays the events
/// that loop reads. `false` off the main thread.
pub fn in_event_tracking() -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    // SAFETY: Generated bindings on the main thread; the run loop and its mode are live
    // objects, and `NSEventTrackingRunLoopMode` is a constant string AppKit exports.
    unsafe {
        let mode = objc2_foundation::NSRunLoop::currentRunLoop().currentMode();
        mode.is_some_and(|mode| &*mode == objc2_app_kit::NSEventTrackingRunLoopMode)
    }
}

/// Whether the Option key is held down now, as the keyboard reports it rather than an
/// event: edom starts in safe mode when it is held at launch (SHELL-0003).
pub fn option_key_held() -> bool {
    // SAFETY: a generated binding of the class property that reads the modifier keys'
    // state now; it takes nothing, needs no application and has no preconditions.
    let flags = unsafe { NSEvent::modifierFlags_class() };
    flags.contains(NSEventModifierFlags::NSEventModifierFlagOption)
}

/// How [`run_plain_window`] sets its window up.
#[derive(Debug, Clone)]
pub struct PlainWindow {
    /// The page to load.
    pub url: String,
    /// Put the web view in a layer-backed plain view, as winit's window puts it in its
    /// own view, instead of making it the window's content view.
    pub subview: bool,
    /// Bring the application to the front with its window key. Off, the window is shown
    /// without taking the keyboard.
    pub activate: bool,
    /// Quit after this many seconds.
    pub exit_after: Option<f64>,
}

/// The state of the application delegate of [`run_plain_window`].
struct PlainIvars {
    activate: bool,
}

declare_class!(
    /// Quits when the window closes and activates the application once it has launched.
    struct PlainDelegate;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`); it does not implement `Drop`.
    unsafe impl ClassType for PlainDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomPlainWindowDelegate";
    }

    impl DeclaredClass for PlainDelegate {
        type Ivars = PlainIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for PlainDelegate {}

    // SAFETY: The method signatures are those of the protocol as `objc2-app-kit` declares
    // them (checked against the generated trait).
    unsafe impl NSApplicationDelegate for PlainDelegate {
        #[method(applicationDidFinishLaunching:)]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            if self.ivars().activate {
                let app = NSApplication::sharedApplication(MainThreadMarker::from(self));
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(true);
            }
        }

        #[method(applicationShouldTerminateAfterLastWindowClosed:)]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            true
        }
    }
);

/// AppKit takes command-line arguments it does not know for documents or URLs to open and
/// asks LaunchServices to open them, which puts up an "application cannot be opened (-50)"
/// dialog for a word that is neither. A program whose arguments are its own calls this
/// before the application launches (before winit's event loop is built).
pub fn ignore_unknown_arguments() {
    // SAFETY: `+[NSUserDefaults standardUserDefaults]` and `registerDefaults:` with a
    // dictionary of strings; NSUserDefaults is thread-safe.
    unsafe {
        let defaults: Retained<AnyObject> =
            msg_send_id![objc2::class!(NSUserDefaults), standardUserDefaults];
        let key = NSString::from_str("NSTreatUnknownArgumentsAsOpen");
        let no = NSString::from_str("NO");
        let registered = NSDictionary::from_vec(&[&*key], vec![no]);
        let _: () = msg_send![&defaults, registerDefaults: &*registered];
    }
}

/// Run an application whose one window holds one WKWebView, with no winit, no editor and
/// no injected script, until the window is closed or Quit (`Cmd-Q`) is chosen; then the
/// process exits. The gestures are turned on as in [`WebViews::create`] and the user agent
/// is the same. It is the baseline that tells whether hosting the web view in winit's
/// window changes how it behaves (WV-0022). Returns only with an error: off the main
/// thread, or with a string that is not a URL.
pub fn run_plain_window(options: &PlainWindow) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    let url_string = NSString::from_str(&options.url);
    // SAFETY: Generated binding called with a live string.
    let url = unsafe { NSURL::URLWithString(&url_string) }
        .ok_or_else(|| format!("not a URL: {}", options.url))?;
    ignore_unknown_arguments();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate: Retained<PlainDelegate> = {
        let this = mtm.alloc::<PlainDelegate>().set_ivars(PlainIvars {
            activate: options.activate,
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    // A menu bar with Quit, as winit gives its applications.
    let menu_bar = NSMenu::new(mtm);
    let app_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::new(mtm);
    // SAFETY: Generated binding called with live strings; `terminate:` is an action
    // NSApplication answers, and the menu sends it down the responder chain.
    let quit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str("Quit"),
            Some(objc2::sel!(terminate:)),
            &NSString::from_str("q"),
        )
    };
    app_menu.addItem(&quit);
    app_item.setSubmenu(Some(&app_menu));
    menu_bar.addItem(&app_item);
    app.setMainMenu(Some(&menu_bar));

    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1100.0, 800.0));
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    // SAFETY: Generated bindings on the main thread with fresh objects. The window is not
    // released when closed, so the `Retained` held here stays its owner and releases it
    // once.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            frame,
            style,
            NSBackingStoreType::NSBackingStoreBuffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setTitle(&NSString::from_str(if options.subview {
        "plain web view (in a subview)"
    } else {
        "plain web view"
    }));

    // SAFETY: Generated bindings called with fresh, live objects on the main thread. The
    // configuration is copied by the web view when it is created; the request is copied
    // by `loadRequest:`.
    let web_view = unsafe {
        let configuration = WKWebViewConfiguration::new();
        // In memory, like edom's own (WV-0024): no plain jar on disk.
        configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore());
        configuration
            .setApplicationNameForUserAgent(Some(&NSString::from_str(user_agent_application())));
        let web_view = WKWebView::initWithFrame_configuration(mtm.alloc(), frame, &configuration);
        web_view.setAllowsBackForwardNavigationGestures(true);
        web_view.setAllowsMagnification(true);
        web_view.loadRequest(&NSURLRequest::requestWithURL(&url));
        web_view
    };
    if options.subview {
        // SAFETY: Generated bindings on the main thread with a fresh view and the live web
        // view; the mask is a documented combination.
        let host = unsafe {
            let host = NSView::initWithFrame(mtm.alloc(), frame);
            host.setWantsLayer(true);
            web_view.setAutoresizingMask(
                NSAutoresizingMaskOptions::NSViewWidthSizable
                    | NSAutoresizingMaskOptions::NSViewHeightSizable,
            );
            host.addSubview(&web_view);
            host
        };
        window.setContentView(Some(&host));
    } else {
        window.setContentView(Some(&web_view));
    }
    window.center();
    if options.activate {
        window.makeKeyAndOrderFront(None);
    } else {
        window.orderFront(None);
    }
    if let Some(seconds) = options.exit_after {
        // SAFETY: `performSelector:withObject:afterDelay:` (NSObject) schedules
        // `terminate:`, which NSApplication answers, with a nil argument, on this
        // thread's run loop.
        unsafe {
            let _: () = msg_send![
                &app,
                performSelector: objc2::sel!(terminate:),
                withObject: std::ptr::null::<AnyObject>(),
                afterDelay: seconds.max(0.0)
            ];
        }
    }
    // SAFETY: Called once, on the main thread, with no other run loop of AppKit's (winit's
    // included) running in this process.
    unsafe { app.run() };
    drop((web_view, window, delegate));
    Ok(())
}

// ----- profiles: an in-memory data store each (WV-0024, WV-0025) ---------------------------

/// What WebKit's names of the kinds of site data start with.
const DATA_TYPE_PREFIX: &str = "WKWebsiteDataType";

/// One profile's data store.
struct Profile {
    store: Retained<WKWebsiteDataStore>,
    /// [`WebViews::open_profile`] was called.
    opened: bool,
    /// The cookies it was given are all in the store: its views may load.
    ready: bool,
    /// The last URL each view of the profile was asked to load before it was ready.
    waiting: Vec<(ViewId, String)>,
    /// Told when the store's cookies change; added once the store is ready.
    observer: Option<Retained<CookieObserver>>,
    /// The store's cookie policy as WebKit reports it (`getCookiePolicy:`): whether it
    /// takes cookies at all. `None` until it answers, or on a WebKit without it.
    cookies_allowed: Rc<Cell<Option<bool>>>,
}

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(observer) = self.observer.take() {
            // SAFETY: Generated bindings on a live store; the observer was added to this
            // store's cookie store and is removed before it is released.
            unsafe {
                self.store
                    .httpCookieStore()
                    .removeObserver(ProtocolObject::from_ref(&*observer));
            }
        }
    }
}

#[derive(Default)]
struct Profiles {
    stores: HashMap<String, Profile>,
    /// The profile of each view.
    of: HashMap<ViewId, String>,
    /// The profiles whose cookies are all in, as the completion handlers say, for
    /// [`WebViews::take_events`] to start.
    arrived: Rc<RefCell<Vec<String>>>,
    /// The profiles whose store is WebKit's persistent store of this identifier
    /// ([`WebViews::persist_profile`], WV-0059); every other one is in memory.
    persistent: HashMap<String, String>,
    /// The profiles closed for the quit: no view of them is made again (WV-0071).
    closed: std::collections::HashSet<String>,
}

struct ObserverIvars {
    profile: String,
    shared: Rc<Shared>,
}

declare_class!(
    /// The cookie observer of one profile's store.
    struct CookieObserver;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`), where WebKit calls cookie observers; it does not
    // implement `Drop`.
    unsafe impl ClassType for CookieObserver {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomCookieObserver";
    }

    impl DeclaredClass for CookieObserver {
        type Ivars = ObserverIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for CookieObserver {}

    // SAFETY: The method signature is the protocol's, as `objc2-web-kit` declares it.
    unsafe impl WKHTTPCookieStoreObserver for CookieObserver {
        #[method(cookiesDidChangeInCookieStore:)]
        fn cookies_did_change(&self, _store: &WKHTTPCookieStore) {
            self.ivars().shared.push(Event::CookiesChanged {
                profile: self.ivars().profile.clone(),
            });
        }
    }
);

impl CookieObserver {
    fn new(mtm: MainThreadMarker, profile: &str, shared: Rc<Shared>) -> Retained<CookieObserver> {
        let this = mtm.alloc::<CookieObserver>().set_ivars(ObserverIvars {
            profile: profile.to_owned(),
            shared,
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }
}

/// Any object as `AnyObject`, for a dictionary of mixed values.
fn any<T: objc2::Message>(object: Retained<T>) -> Retained<AnyObject> {
    // SAFETY: Every Objective-C object is an `AnyObject`; the retain count moves over.
    unsafe { Retained::cast(object) }
}

/// A cookie as WebKit's cookie store takes it. `None` for one `NSHTTPCookie` refuses
/// (no domain, for one).
fn ns_cookie(cookie: &Cookie) -> Option<Retained<NSHTTPCookie>> {
    let http_only = NSString::from_str("HttpOnly");
    let yes = || any(NSString::from_str("TRUE"));
    // SAFETY: The property keys are the framework's constant strings, live for the
    // process; `cookieWithProperties:` copies what it keeps. `HttpOnly` is the key
    // `NSHTTPCookie` reads for that flag (it has no public constant).
    unsafe {
        let mut keys: Vec<&NSString> = vec![
            NSHTTPCookieName,
            NSHTTPCookieValue,
            NSHTTPCookieDomain,
            NSHTTPCookiePath,
        ];
        let mut values = vec![
            any(NSString::from_str(&cookie.name)),
            any(NSString::from_str(&cookie.value)),
            any(NSString::from_str(&cookie.domain)),
            any(NSString::from_str(&cookie.path)),
        ];
        if let Some(at) = cookie.expires {
            keys.push(NSHTTPCookieExpires);
            values.push(any(NSDate::dateWithTimeIntervalSince1970(at as f64)));
        }
        if cookie.secure {
            keys.push(NSHTTPCookieSecure);
            values.push(yes());
        }
        if cookie.http_only {
            keys.push(&http_only);
            values.push(yes());
        }
        match cookie.same_site {
            SameSite::Unset => {}
            SameSite::Lax => {
                keys.push(NSHTTPCookieSameSitePolicy);
                values.push(any(NSString::from_str(
                    &NSHTTPCookieSameSiteLax.to_string(),
                )));
            }
            SameSite::Strict => {
                keys.push(NSHTTPCookieSameSitePolicy);
                values.push(any(NSString::from_str(
                    &NSHTTPCookieSameSiteStrict.to_string(),
                )));
            }
        }
        let properties: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_vec(&keys, values);
        NSHTTPCookie::cookieWithProperties(&properties)
    }
}

/// A cookie of WebKit's cookie store as plain data.
fn cookie_of(cookie: &NSHTTPCookie) -> Cookie {
    // SAFETY: Property reads of a live cookie.
    unsafe {
        let same_site = cookie
            .sameSitePolicy()
            .map(|policy| policy.to_string().to_ascii_lowercase());
        Cookie {
            name: cookie.name().to_string(),
            value: cookie.value().to_string(),
            domain: cookie.domain().to_string(),
            path: cookie.path().to_string(),
            expires: cookie
                .expiresDate()
                .map(|date| date.timeIntervalSince1970().round() as i64),
            created: None,
            secure: cookie.isSecure(),
            http_only: cookie.isHTTPOnly(),
            same_site: match same_site.as_deref() {
                Some("lax") => SameSite::Lax,
                Some("strict") => SameSite::Strict,
                _ => SameSite::Unset,
            },
        }
    }
}

/// Whether `cookie`'s properties say it is held for one top-level site
/// ([`crate::jar::names_a_partition`]).
fn cookie_partitioned(cookie: &NSHTTPCookie) -> bool {
    // SAFETY: A property read of a live cookie; the dictionary is retained here.
    let Some(properties) = (unsafe { cookie.properties() }) else {
        return false;
    };
    let (keys, values) = properties.to_vecs();
    keys.iter().zip(values).any(|(key, value)| {
        // SAFETY: Every object answers `description` with a live string.
        let text: Retained<NSString> = unsafe { msg_send_id![value, description] };
        crate::jar::names_a_partition(&key.to_string(), &text.to_string())
    })
}

/// The kinds of a record's data, short and sorted.
fn kinds_of(types: &NSSet<NSString>) -> Vec<String> {
    let mut kinds: Vec<String> = types
        .iter()
        .map(|kind| {
            let kind = kind.to_string();
            kind.strip_prefix(DATA_TYPE_PREFIX)
                .map(str::to_owned)
                .unwrap_or(kind)
        })
        .collect();
    kinds.sort();
    kinds
}

/// Ask `store` for its cookie policy (spec/web/browser-security.md#R25): the cell holds
/// whether it takes cookies once WebKit answers. The policy is all or nothing
/// (`WKCookiePolicyAllow`, `Disallow`); WebKit has no public setting for third-party
/// cookies, partitioning or Intelligent Tracking Prevention, whose `_`-prefixed settings
/// edom does not use (R2), so those are established by what a page can do (the windowed
/// test `third_party_cookies_and_storage_are_what_webkit_allows`).
fn read_cookie_policy(store: &WKWebsiteDataStore) -> Rc<Cell<Option<bool>>> {
    let cell = Rc::new(Cell::new(None));
    let answer = cell.clone();
    // SAFETY: A property read of a live store.
    let cookie_store = unsafe { store.httpCookieStore() };
    // SAFETY: `respondsToSelector:` on a live cookie store takes a selector and returns a
    // BOOL.
    let can: bool =
        unsafe { msg_send![&cookie_store, respondsToSelector: objc2::sel!(getCookiePolicy:)] };
    if !can {
        return cell;
    }
    let block = RcBlock::new(move |policy: WKCookiePolicy| {
        answer.set(Some(policy == WKCookiePolicy::Allow));
    });
    // SAFETY: Generated binding (macOS 14, checked above) on a live cookie store; WebKit
    // copies the block and calls it once, on the main thread.
    unsafe { cookie_store.getCookiePolicy(&block) };
    cell
}

impl WebViews {
    /// The store of `profile`, made (in memory unless the profile was made persistent,
    /// not ready) the first time.
    fn profile(&mut self, name: &str) -> &mut Profile {
        if !self.profiles.stores.contains_key(name) {
            let store = self.new_profile_store(name);
            let cookies_allowed = read_cookie_policy(&store);
            self.profiles.stores.insert(
                name.to_owned(),
                Profile {
                    store,
                    opened: false,
                    ready: false,
                    waiting: Vec::new(),
                    observer: None,
                    cookies_allowed,
                },
            );
        }
        self.profiles
            .stores
            .get_mut(name)
            .expect("the profile's store is made above")
    }

    /// The store for a new view `view` of `profile`.
    fn profile_store(&mut self, view: ViewId, profile: &str) -> Retained<WKWebsiteDataStore> {
        self.profiles.of.insert(view, profile.to_owned());
        self.profile(profile).store.clone()
    }

    /// The profile of `view`.
    pub fn profile_of(&self, view: ViewId) -> Option<&str> {
        self.profiles.of.get(&view).map(String::as_str)
    }

    /// Put `cookies` into the store of `profile`, and once they are all in let its views
    /// load ([`Event::ProfileReady`]). Until then a view of the profile loads nothing, so
    /// that no page starts without the cookies it had. Only the first call for a profile
    /// does anything.
    pub fn open_profile(&mut self, profile: &str, cookies: &[Cookie]) {
        let shared = self.shared.clone();
        let arrived = self.profiles.arrived.clone();
        let entry = self.profile(profile);
        if entry.opened {
            return;
        }
        entry.opened = true;
        let name = profile.to_owned();
        let done = Rc::new(move || {
            arrived.borrow_mut().push(name.clone());
            shared.push(Event::ProfileReady {
                profile: name.clone(),
            });
        });
        let built: Vec<Retained<NSHTTPCookie>> = cookies.iter().filter_map(ns_cookie).collect();
        if built.is_empty() {
            done();
            return;
        }
        let left = Rc::new(Cell::new(built.len()));
        // SAFETY: A property read of a live store.
        let cookie_store = unsafe { entry.store.httpCookieStore() };
        for cookie in &built {
            let (left, done) = (left.clone(), done.clone());
            let block = RcBlock::new(move || {
                left.set(left.get().saturating_sub(1));
                if left.get() == 0 {
                    done();
                }
            });
            // SAFETY: Generated binding with a live cookie; WebKit copies the block and
            // calls it once, on the main thread.
            unsafe { cookie_store.setCookie_completionHandler(cookie, Some(&block)) };
        }
    }

    /// Mark the profiles whose cookies are in as ready, watch their cookies, and load what
    /// their views were asked to load meanwhile.
    fn start_ready_profiles(&mut self) {
        let arrived: Vec<String> = std::mem::take(&mut *self.profiles.arrived.borrow_mut());
        for name in arrived {
            let (mtm, shared) = (self.mtm, self.shared.clone());
            let Some(entry) = self.profiles.stores.get_mut(&name) else {
                continue;
            };
            entry.ready = true;
            if entry.observer.is_none() {
                let observer = CookieObserver::new(mtm, &name, shared);
                // SAFETY: Generated bindings on a live store. The store does not retain
                // its observers; `Profile` keeps it and removes it before releasing it.
                unsafe {
                    entry
                        .store
                        .httpCookieStore()
                        .addObserver(ProtocolObject::from_ref(&*observer));
                }
                entry.observer = Some(observer);
            }
            let waiting = std::mem::take(&mut entry.waiting);
            for (view, url) in waiting {
                self.load(view, &url);
            }
        }
    }

    /// Whether `view` must wait for its profile before loading `url`; if so it is kept to
    /// load then.
    fn hold_load(&mut self, view: ViewId, url: &str) -> bool {
        let Some(name) = self.profiles.of.get(&view) else {
            return false;
        };
        let Some(entry) = self.profiles.stores.get_mut(name) else {
            return false;
        };
        if entry.ready {
            return false;
        }
        entry.waiting.retain(|(waiting, _)| *waiting != view);
        entry.waiting.push((view, url.to_owned()));
        true
    }

    fn forget_profile_view(&mut self, view: ViewId) {
        if let Some(name) = self.profiles.of.remove(&view) {
            if let Some(entry) = self.profiles.stores.get_mut(&name) {
                entry.waiting.retain(|(waiting, _)| *waiting != view);
            }
        }
    }

    /// Ask for every cookie of `profile`'s store; answered with [`Event::Cookies`].
    pub fn fetch_cookies(&mut self, profile: &str) {
        let shared = self.shared.clone();
        let name = profile.to_owned();
        let entry = self.profile(profile);
        let block = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
            // SAFETY: WebKit passes a live array, valid for the duration of the call.
            let cookies = unsafe { cookies.as_ref() };
            // A cookie held for one top-level site stays in the store and out of the jar
            // (spec/web/browser-security.md#R26).
            let cookies: Vec<Cookie> = cookies
                .iter()
                .filter(|cookie| !cookie_partitioned(cookie))
                .map(cookie_of)
                .collect();
            shared.push(Event::Cookies {
                profile: name.clone(),
                cookies,
            });
        });
        // SAFETY: Generated bindings on a live store; WebKit copies the block and calls it
        // once, on the main thread.
        unsafe { entry.store.httpCookieStore().getAllCookies(&block) };
    }

    /// Ask what `profile`'s store holds, per site; answered with [`Event::SiteData`].
    pub fn fetch_site_data(&mut self, profile: &str) {
        let shared = self.shared.clone();
        let name = profile.to_owned();
        let entry = self.profile(profile);
        let block = RcBlock::new(move |records: NonNull<NSArray<WKWebsiteDataRecord>>| {
            // SAFETY: WebKit passes a live array of live records for the call.
            let records = unsafe { records.as_ref() };
            let mut sites: Vec<SiteData> = records
                .iter()
                // SAFETY: Property reads of a live record of that array.
                .map(|record| unsafe {
                    SiteData {
                        site: record.displayName().to_string(),
                        kinds: kinds_of(&record.dataTypes()),
                    }
                })
                .collect();
            sites.sort_by(|a, b| a.site.cmp(&b.site));
            shared.push(Event::SiteData {
                profile: name.clone(),
                sites,
            });
        });
        // SAFETY: Generated bindings on a live store; WebKit copies the block and calls it
        // once, on the main thread.
        unsafe {
            entry.store.fetchDataRecordsOfTypes_completionHandler(
                &WKWebsiteDataStore::allWebsiteDataTypes(),
                &block,
            );
        }
    }

    /// Remove every kind of data `profile`'s store holds for `site` ([`site_matches`]),
    /// or for every site; answered with [`Event::SiteDataCleared`]. The cookie observer
    /// hears of removed cookies as of any other change.
    pub fn clear_site_data(&mut self, profile: &str, site: Option<&str>) {
        let shared = self.shared.clone();
        let name = profile.to_owned();
        let wanted = site.map(str::to_owned);
        let store = self.profile(profile).store.clone();
        let target = store.clone();
        let block = RcBlock::new(move |records: NonNull<NSArray<WKWebsiteDataRecord>>| {
            // SAFETY: WebKit passes a live array of live records for the call. Asking the
            // store to remove data from here touches no Rust state; the records are
            // retained into an array of our own first, and WebKit copies the block.
            unsafe {
                let records = records.as_ref();
                let chosen: Vec<Retained<WKWebsiteDataRecord>> = records
                    .iter()
                    .filter(|record| {
                        wanted.as_deref().is_none_or(|wanted| {
                            site_matches(&record.displayName().to_string(), wanted)
                        })
                    })
                    .map(|record| record.retain())
                    .collect();
                let sites: Vec<String> = chosen
                    .iter()
                    .map(|record| record.displayName().to_string())
                    .collect();
                let (shared, name) = (shared.clone(), name.clone());
                let done = RcBlock::new(move || {
                    shared.push(Event::SiteDataCleared {
                        profile: name.clone(),
                        sites: sites.clone(),
                    });
                });
                target.removeDataOfTypes_forDataRecords_completionHandler(
                    &WKWebsiteDataStore::allWebsiteDataTypes(),
                    &NSArray::from_vec(chosen),
                    &done,
                );
            }
        });
        // SAFETY: Generated bindings on a live store; WebKit copies the block and calls it
        // once, on the main thread.
        unsafe {
            store.fetchDataRecordsOfTypes_completionHandler(
                &WKWebsiteDataStore::allWebsiteDataTypes(),
                &block,
            );
        }
    }
}

// ----- site data kept between runs: a persistent store per saved profile (WV-0059) ---------
//
// The sealing is `sitedata.rs`'s. Here: WebKit's persistent store of edom's naming, where
// WebKit keeps it, and keeping it out of backups.

/// Whether this WebKit makes persistent stores of the application's naming
/// (`dataStoreForIdentifier:`, macOS 14).
pub fn persistent_stores_supported() -> bool {
    let Some(class) = AnyClass::get("WKWebsiteDataStore") else {
        return false;
    };
    // SAFETY: `respondsToSelector:` (NSObject) asked of the class object itself, whose
    // class methods it answers for; it takes any selector.
    let answer: Bool =
        unsafe { msg_send![class, respondsToSelector: objc2::sel!(dataStoreForIdentifier:)] };
    answer.as_bool()
}

/// Where WebKit keeps the stores made with `dataStoreForIdentifier:` for this process:
/// `<Library>/WebKit/<bundle identifier, or the process's name>/WebsiteDataStore`, each in
/// a directory named by its identifier in lower case. That is WebKit's rule for an
/// application without a sandbox container (`WebsiteDataStoreCocoa.mm`), checked with a
/// probe on macOS 27 (WV-0059). No public interface moves it. `None` without a Library
/// directory.
pub fn website_data_stores_dir() -> Option<PathBuf> {
    // SAFETY: `+[NSFileManager defaultManager]` returns the shared manager;
    // `URLsForDirectory:inDomains:` takes NSLibraryDirectory (5) and NSUserDomainMask (1)
    // and returns an array of URLs; `firstObject` returns one or nil, `path` a string or
    // nil. `+[NSProcessInfo processInfo]` returns the shared object, `processName` a
    // string. All are documented as safe from any thread.
    unsafe {
        let manager: Retained<AnyObject> =
            msg_send_id![AnyClass::get("NSFileManager")?, defaultManager];
        let urls: Retained<NSArray<NSURL>> =
            msg_send_id![&*manager, URLsForDirectory: 5usize, inDomains: 1usize];
        let library = urls.firstObject()?.path()?.to_string();
        if library.is_empty() {
            return None;
        }
        let name = match objc2_foundation::NSBundle::mainBundle().bundleIdentifier() {
            Some(id) => id.to_string(),
            None => {
                let info: Retained<AnyObject> =
                    msg_send_id![AnyClass::get("NSProcessInfo")?, processInfo];
                let name: Retained<NSString> = msg_send_id![&*info, processName];
                name.to_string()
            }
        };
        if name.is_empty() || name.contains('/') {
            return None;
        }
        Some(
            PathBuf::from(library)
                .join("WebKit")
                .join(name)
                .join("WebsiteDataStore"),
        )
    }
}

/// Keep `path` out of Time Machine's backups (`NSURLIsExcludedFromBackupKey`, which
/// stays with the item): the plain files of a persistent store while edom runs.
pub fn exclude_from_backup(path: &Path) -> Result<(), String> {
    // SAFETY: `fileURLWithPath:` takes any string; `numberWithBool:` returns an NSNumber;
    // `setResourceValue:forKey:error:` (NSURL) takes it, the key's string (the
    // constant's value is its name) and a null error pointer, which it may leave
    // unwritten, and returns a BOOL.
    let done: Bool = unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let yes: Retained<AnyObject> =
            msg_send_id![objc2::class!(NSNumber), numberWithBool: Bool::YES];
        msg_send![
            &*url,
            setResourceValue: &*yes,
            forKey: &*NSString::from_str("NSURLIsExcludedFromBackupKey"),
            error: std::ptr::null_mut::<*mut AnyObject>()
        ]
    };
    if done.as_bool() {
        Ok(())
    } else {
        Err(format!("{}: not excluded from backups", path.display()))
    }
}

impl WebViews {
    /// Make `profile`'s store WebKit's persistent store `id` (a UUID) rather than one in
    /// memory. Only before the store exists: its views, its extension controller (whose
    /// default store it then is, as the views'), its cookies and its site data all use the
    /// one store made at the first need.
    pub fn persist_profile(&mut self, profile: &str, id: &str) -> Result<(), String> {
        if self.profiles.stores.contains_key(profile) {
            return Err(format!("the {profile} profile's store exists already"));
        }
        if !persistent_stores_supported() {
            return Err("this WebKit has no persistent stores of an application's own".to_owned());
        }
        if NSUUID::from_string(&NSString::from_str(id)).is_none() {
            return Err(format!("{id} is not a UUID"));
        }
        self.profiles
            .persistent
            .insert(profile.to_owned(), id.to_owned());
        Ok(())
    }

    /// Whether `profile`'s store is (or will be) a persistent one.
    pub fn profile_persistent(&self, profile: &str) -> bool {
        self.profiles.persistent.contains_key(profile)
    }

    /// When edom quits, before `profile`'s site data is sealed (WV-0071): end every view
    /// of the profile, its extension pages and popup, unload its extensions (their
    /// background pages end) and let go of its store, so that nothing more writes to the store's files once its
    /// pages' last writes are in; from now on no view of it is made. How many views
    /// ended.
    pub fn close_profile(&mut self, profile: &str) -> usize {
        self.profiles.closed.insert(profile.to_owned());
        let views: Vec<ViewId> = self
            .profiles
            .of
            .iter()
            .filter(|(_, name)| name.as_str() == profile)
            .map(|(view, _)| *view)
            .collect();
        for view in &views {
            self.destroy(*view);
        }
        let loaded: Vec<String> = self
            .ext
            .contexts
            .keys()
            .filter(|(_, place)| place == profile)
            .map(|(id, _)| id.clone())
            .collect();
        for id in loaded {
            self.stop_extension(&id, Some(profile));
        }
        self.profiles.stores.remove(profile);
        views.len()
    }

    /// Whether `profile` was closed for the quit ([`WebViews::close_profile`]).
    fn profile_closed(&self, profile: &str) -> bool {
        self.profiles.closed.contains(profile)
    }

    /// A new store for `profile`: the persistent one it was given, else one in memory.
    fn new_profile_store(&self, profile: &str) -> Retained<WKWebsiteDataStore> {
        let id = self
            .profiles
            .persistent
            .get(profile)
            .and_then(|id| NSUUID::from_string(&NSString::from_str(id)));
        match id {
            // SAFETY: Generated binding, on the main thread, with a live UUID;
            // `persist_profile` checked that this WebKit has it.
            Some(id) => unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&id) },
            // SAFETY: Generated binding, on the main thread.
            None => unsafe { WKWebsiteDataStore::nonPersistentDataStore() },
        }
    }
}

// ----- Safari web extensions (WV-0035 to WV-0040) -------------------------------------------
//
// WebKit's `WKWebExtension` classes exist from macOS 15.4 on and are not in the pinned
// `objc2-web-kit`, so they are reached by name: classes with `AnyClass::get` and messages
// with `msg_send!` on `AnyObject`, each with the signature of the SDK's header
// (`WKWebExtension*.h`, macOS 27 SDK). The three protocols a host implements (tab, window,
// controller delegate) are declared below without methods; `declare_class!` registers the
// methods each class implements and, in debug builds, checks that each selector is one of
// the protocol's.

extern_protocol!(
    /// `WKWebExtensionTab`.
    ///
    /// # Safety
    ///
    /// A class that conforms implements the protocol's methods with the header's signatures.
    #[allow(clippy::missing_safety_doc)]
    unsafe trait WebExtensionTab: NSObjectProtocol {}

    unsafe impl ProtocolType for dyn WebExtensionTab {
        const NAME: &'static str = "WKWebExtensionTab";
    }
);

extern_protocol!(
    /// `WKWebExtensionWindow`.
    ///
    /// # Safety
    ///
    /// A class that conforms implements the protocol's methods with the header's signatures.
    #[allow(clippy::missing_safety_doc)]
    unsafe trait WebExtensionWindow: NSObjectProtocol {}

    unsafe impl ProtocolType for dyn WebExtensionWindow {
        const NAME: &'static str = "WKWebExtensionWindow";
    }
);

extern_protocol!(
    /// `WKWebExtensionControllerDelegate`.
    ///
    /// # Safety
    ///
    /// A class that conforms implements the protocol's methods with the header's signatures.
    #[allow(clippy::missing_safety_doc)]
    unsafe trait WebExtensionControllerDelegate: NSObjectProtocol {}

    unsafe impl ProtocolType for dyn WebExtensionControllerDelegate {
        const NAME: &'static str = "WKWebExtensionControllerDelegate";
    }
);

/// `WKWebExtensionContextPermissionStatusGrantedExplicitly` and `...DeniedExplicitly`.
const GRANTED_EXPLICITLY: isize = 3;
const DENIED_EXPLICITLY: isize = -3;
/// `WKWebExtensionContextErrorNoBackgroundContent`: an extension without background
/// content has nothing to start, which is no failure.
const NO_BACKGROUND_CONTENT: isize = 5;
/// `WKWebExtensionTabChangedProperties`: loading, title and URL.
const TAB_LOADING: usize = 1 << 1;
const TAB_TITLE: usize = 1 << 7;
const TAB_URL: usize = 1 << 8;
/// The size of the popup's web view, in points: Safari's largest popup is 800 by 600.
const POPUP_SIZE: (f64, f64) = (400.0, 600.0);

/// A completion handler of the controller's delegate that waits for the host to make a
/// tab ([`WebViews::complete_tab_request`]).
enum TabRequest {
    /// `openNewTabUsingConfiguration`: called with the new tab.
    Tab(RcBlock<dyn Fn(*mut AnyObject, *mut NSError)>),
    /// `openOptionsPageForExtensionContext`: called with no error once the page is open.
    Done(RcBlock<dyn Fn(*mut NSError)>),
    /// A tab of `windows.create`, whose handler was called already.
    Nothing,
}

/// A question of the controller's delegate that WebKit waits on ([`Event::ExtensionAsk`]):
/// its handler takes the subset of `offered` that is allowed, and an expiration date.
struct ExtAsk {
    block: RcBlock<dyn Fn(*mut AnyObject, *mut AnyObject)>,
    offered: Vec<(String, Retained<AnyObject>)>,
}

/// What the extension classes' callbacks share with [`WebViews`].
#[derive(Default)]
struct ExtShared {
    /// Extensions WebKit has read, for [`WebViews::take_events`] to keep.
    opened: RefCell<Vec<(String, Retained<AnyObject>)>>,
    /// Extension ids by the unique identifier of their contexts.
    ids: RefCell<HashMap<String, String>>,
    tab_requests: RefCell<HashMap<u64, TabRequest>>,
    asks: RefCell<HashMap<u64, ExtAsk>>,
}

struct WindowIvars {
    private: bool,
    tabs: RefCell<Vec<Retained<ExtTab>>>,
    active: RefCell<Option<Retained<ExtTab>>>,
}

declare_class!(
    /// The edom frame as a window of extension tabs: one per profile, so one per
    /// controller.
    struct ExtWindow;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`), where WebKit calls it; it does not implement `Drop`.
    unsafe impl ClassType for ExtWindow {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomWebExtensionWindow";
    }

    impl DeclaredClass for ExtWindow {
        type Ivars = WindowIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for ExtWindow {}

    // SAFETY: The signatures are those of `WKWebExtensionWindow.h`: the context is an
    // object, `NSInteger` enums are `isize`, `BOOL` is `Bool`, and the completion handler
    // takes an optional `NSError`.
    unsafe impl WebExtensionWindow for ExtWindow {
        #[method_id(tabsForWebExtensionContext:)]
        fn tabs_for(&self, _context: &AnyObject) -> Retained<NSArray<AnyObject>> {
            let tabs = self.ivars().tabs.borrow();
            NSArray::from_vec(tabs.iter().map(|tab| any(tab.retain())).collect())
        }

        #[method_id(activeTabForWebExtensionContext:)]
        fn active_tab(&self, _context: &AnyObject) -> Option<Retained<AnyObject>> {
            let active = self.ivars().active.borrow();
            active.as_ref().map(|tab| any(tab.retain()))
        }

        #[method(windowTypeForWebExtensionContext:)]
        fn window_type(&self, _context: &AnyObject) -> isize {
            0
        }

        #[method(windowStateForWebExtensionContext:)]
        fn window_state(&self, _context: &AnyObject) -> isize {
            0
        }

        #[method(isPrivateForWebExtensionContext:)]
        fn is_private(&self, _context: &AnyObject) -> Bool {
            Bool::new(self.ivars().private)
        }

        #[method(focusForWebExtensionContext:completionHandler:)]
        fn focus_window(&self, _context: &AnyObject, handler: &block2::Block<dyn Fn(*mut NSError)>) {
            handler.call((std::ptr::null_mut(),));
        }
    }
);

impl ExtWindow {
    fn new(mtm: MainThreadMarker, private: bool) -> Retained<ExtWindow> {
        let this = mtm.alloc::<ExtWindow>().set_ivars(WindowIvars {
            private,
            tabs: RefCell::default(),
            active: RefCell::default(),
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }
}

struct TabIvars {
    view: Cell<ViewId>,
    profile: String,
    web_view: Retained<WKWebView>,
    /// The window's tab list holds the tab and the tab holds the window: the cycle is
    /// broken when the view goes ([`WebViews::forget_tab`]).
    window: Retained<ExtWindow>,
    shared: Rc<Shared>,
    selected: Cell<bool>,
}

declare_class!(
    /// A page buffer's web view as an extension tab.
    struct ExtTab;

    // SAFETY: As for `ExtWindow`.
    unsafe impl ClassType for ExtTab {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomWebExtensionTab";
    }

    impl DeclaredClass for ExtTab {
        type Ivars = TabIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for ExtTab {}

    // SAFETY: The signatures are those of `WKWebExtensionTab.h`: objects for the context
    // and the URL, `NSUInteger` is `usize`, `BOOL` is `Bool`, and each completion handler
    // takes an optional `NSError`. Each handler is called once, before returning: what the
    // host does about an activation or a close arrives later as a buffer change.
    unsafe impl WebExtensionTab for ExtTab {
        #[method_id(windowForWebExtensionContext:)]
        fn window_for(&self, _context: &AnyObject) -> Option<Retained<AnyObject>> {
            Some(any(self.ivars().window.retain()))
        }

        #[method(indexInWindowForWebExtensionContext:)]
        fn index_in_window(&self, _context: &AnyObject) -> usize {
            let tabs = self.ivars().window.ivars().tabs.borrow();
            tabs.iter()
                .position(|tab| std::ptr::eq(&**tab, self))
                .unwrap_or(0)
        }

        #[method_id(webViewForWebExtensionContext:)]
        fn web_view_for(&self, _context: &AnyObject) -> Option<Retained<WKWebView>> {
            Some(self.ivars().web_view.clone())
        }

        #[method_id(titleForWebExtensionContext:)]
        fn title_for(&self, _context: &AnyObject) -> Option<Retained<NSString>> {
            // SAFETY: A property read of a live web view.
            unsafe { self.ivars().web_view.title() }
        }

        #[method_id(urlForWebExtensionContext:)]
        fn url_for(&self, _context: &AnyObject) -> Option<Retained<NSURL>> {
            // SAFETY: A property read of a live web view.
            unsafe { self.ivars().web_view.URL() }
        }

        #[method(isLoadingCompleteForWebExtensionContext:)]
        fn loading_complete(&self, _context: &AnyObject) -> Bool {
            // SAFETY: A property read of a live web view.
            Bool::new(!unsafe { self.ivars().web_view.isLoading() })
        }

        #[method(isSelectedForWebExtensionContext:)]
        fn is_selected(&self, _context: &AnyObject) -> Bool {
            Bool::new(self.ivars().selected.get())
        }

        #[method(activateForWebExtensionContext:completionHandler:)]
        fn activate(&self, _context: &AnyObject, handler: &block2::Block<dyn Fn(*mut NSError)>) {
            self.act(TabAction::Activate);
            handler.call((std::ptr::null_mut(),));
        }

        #[method(setSelected:forWebExtensionContext:completionHandler:)]
        fn set_selected(
            &self,
            selected: Bool,
            _context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            if selected.as_bool() {
                self.act(TabAction::Activate);
            }
            handler.call((std::ptr::null_mut(),));
        }

        #[method(loadURL:forWebExtensionContext:completionHandler:)]
        fn load_url(
            &self,
            url: &NSURL,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            // Not loaded here: the tab's page did not start it, and its navigation would be
            // decided as that page's (spec/web/browser-security.md#R86). The editor checks
            // it as it checks a new tab of the extension's (R60) and loads it, or says why
            // not.
            // SAFETY: A property read of a live context: a string.
            let unique: Retained<NSString> = unsafe { msg_send_id![context, uniqueIdentifier] };
            let id = self
                .ivars()
                .shared
                .ext
                .ids
                .borrow()
                .get(&unique.to_string())
                .cloned();
            if let (Some(id), Some(url)) = (id, url_string(url)) {
                self.act(TabAction::Load { id, url });
            }
            handler.call((std::ptr::null_mut(),));
        }

        #[method(reloadFromOrigin:forWebExtensionContext:completionHandler:)]
        fn reload_tab(
            &self,
            from_origin: Bool,
            _context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            // SAFETY: Generated bindings on a live view.
            unsafe {
                if from_origin.as_bool() {
                    self.ivars().web_view.reloadFromOrigin();
                } else {
                    self.ivars().web_view.reload();
                }
            }
            handler.call((std::ptr::null_mut(),));
        }

        #[method(goBackForWebExtensionContext:completionHandler:)]
        fn go_back(&self, _context: &AnyObject, handler: &block2::Block<dyn Fn(*mut NSError)>) {
            // SAFETY: A generated binding on a live view.
            unsafe { self.ivars().web_view.goBack() };
            handler.call((std::ptr::null_mut(),));
        }

        #[method(goForwardForWebExtensionContext:completionHandler:)]
        fn go_forward(&self, _context: &AnyObject, handler: &block2::Block<dyn Fn(*mut NSError)>) {
            // SAFETY: A generated binding on a live view.
            unsafe { self.ivars().web_view.goForward() };
            handler.call((std::ptr::null_mut(),));
        }

        #[method(closeForWebExtensionContext:completionHandler:)]
        fn close_tab(&self, _context: &AnyObject, handler: &block2::Block<dyn Fn(*mut NSError)>) {
            self.act(TabAction::Close);
            handler.call((std::ptr::null_mut(),));
        }
    }
);

impl ExtTab {
    fn new(
        mtm: MainThreadMarker,
        view: ViewId,
        profile: &str,
        web_view: Retained<WKWebView>,
        window: Retained<ExtWindow>,
        shared: Rc<Shared>,
    ) -> Retained<ExtTab> {
        let this = mtm.alloc::<ExtTab>().set_ivars(TabIvars {
            view: Cell::new(view),
            profile: profile.to_owned(),
            web_view,
            window,
            shared,
            selected: Cell::new(false),
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }

    fn act(&self, action: TabAction) {
        self.ivars().shared.push(Event::ExtensionTab {
            view: self.ivars().view.get(),
            action,
        });
    }
}

/// The tab `object` is, if it is one of ours.
fn tab_view(object: &AnyObject) -> Option<ViewId> {
    // SAFETY: `isKindOfClass:` is valid for any object and returns a BOOL.
    let ours: bool = unsafe { msg_send![object, isKindOfClass: ExtTab::class()] };
    if !ours {
        return None;
    }
    // SAFETY: Just checked to be an `ExtTab`; the reference does not outlive `object`.
    let tab = unsafe { &*(object as *const AnyObject).cast::<ExtTab>() };
    Some(tab.ivars().view.get())
}

struct ControllerIvars {
    profile: String,
    shared: Rc<Shared>,
    window: Retained<ExtWindow>,
}

declare_class!(
    /// The delegate of one profile's extension controller.
    struct ExtDelegate;

    // SAFETY: As for `ExtWindow`.
    unsafe impl ClassType for ExtDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomWebExtensionControllerDelegate";
    }

    impl DeclaredClass for ExtDelegate {
        type Ivars = ControllerIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for ExtDelegate {}

    // SAFETY: The signatures are those of `WKWebExtensionControllerDelegate.h`: objects for
    // the controller, the context, the configurations, the action and the sets; a nullable
    // tab is `Option<&AnyObject>`. Every completion handler is called exactly once: at once,
    // or copied and kept until the host answers (`complete_tab_request`,
    // `answer_extension`) or the views go (`Drop`), which refuses.
    unsafe impl WebExtensionControllerDelegate for ExtDelegate {
        #[method_id(webExtensionController:openWindowsForExtensionContext:)]
        fn open_windows(
            &self,
            _controller: &AnyObject,
            _context: &AnyObject,
        ) -> Retained<NSArray<AnyObject>> {
            NSArray::from_vec(vec![any(self.ivars().window.retain())])
        }

        #[method_id(webExtensionController:focusedWindowForExtensionContext:)]
        fn focused_window(
            &self,
            _controller: &AnyObject,
            _context: &AnyObject,
        ) -> Option<Retained<AnyObject>> {
            Some(any(self.ivars().window.retain()))
        }

        #[method(webExtensionController:openNewTabUsingConfiguration:forExtensionContext:completionHandler:)]
        fn open_new_tab(
            &self,
            _controller: &AnyObject,
            configuration: &AnyObject,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut AnyObject, *mut NSError)>,
        ) {
            // SAFETY: Property reads of a live `WKWebExtensionTabConfiguration`: `url`
            // returns an `NSURL` or nil, `shouldBeActive` a BOOL.
            let (url, active) = unsafe {
                let url: Option<Retained<NSURL>> = msg_send_id![configuration, url];
                let active: bool = msg_send![configuration, shouldBeActive];
                (url, active)
            };
            let url = url.and_then(|url| url_string(&url));
            self.open_tab(context, url, active, TabRequest::Tab(handler.copy()));
        }

        #[method(webExtensionController:openNewWindowUsingConfiguration:forExtensionContext:completionHandler:)]
        fn open_new_window(
            &self,
            _controller: &AnyObject,
            configuration: &AnyObject,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut AnyObject, *mut NSError)>,
        ) {
            // SAFETY: A property read of a live `WKWebExtensionWindowConfiguration`:
            // `tabURLs` is an array of URLs.
            let urls: Retained<NSArray<NSURL>> = unsafe { msg_send_id![configuration, tabURLs] };
            let mut urls: Vec<Option<String>> = urls.iter().map(url_string).collect();
            if urls.is_empty() {
                urls.push(None);
            }
            // The tabs of the window are page buffers of the one frame: the window is
            // this profile's, and its tabs come as the buffers are made.
            for (index, url) in urls.into_iter().enumerate() {
                self.open_tab(context, url, index == 0, TabRequest::Nothing);
            }
            let window = Retained::as_ptr(&self.ivars().window).cast_mut().cast::<AnyObject>();
            handler.call((window, std::ptr::null_mut()));
        }

        #[method(webExtensionController:openOptionsPageForExtensionContext:completionHandler:)]
        fn open_options_page(
            &self,
            _controller: &AnyObject,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            // SAFETY: A property read of a live context: an `NSURL` or nil.
            let url: Option<Retained<NSURL>> = unsafe { msg_send_id![context, optionsPageURL] };
            let url = url.and_then(|url| url_string(&url));
            self.open_tab(context, url, true, TabRequest::Done(handler.copy()));
        }

        #[method(webExtensionController:promptForPermissions:inTab:forExtensionContext:completionHandler:)]
        fn prompt_for_permissions(
            &self,
            _controller: &AnyObject,
            permissions: &NSSet<NSString>,
            tab: Option<&AnyObject>,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut AnyObject, *mut AnyObject)>,
        ) {
            let offered: Vec<(String, Retained<AnyObject>)> = permissions
                .iter()
                .map(|name| (name.to_string(), any(NSString::from_str(&name.to_string()))))
                .collect();
            let names = sorted(offered.iter().map(|(name, _)| name.clone()));
            self.ask(context, tab, ExtensionQuestion::Permissions(names), offered, handler);
        }

        #[method(webExtensionController:promptForPermissionToAccessURLs:inTab:forExtensionContext:completionHandler:)]
        fn prompt_for_urls(
            &self,
            _controller: &AnyObject,
            urls: &NSSet<NSURL>,
            tab: Option<&AnyObject>,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut AnyObject, *mut AnyObject)>,
        ) {
            let offered: Vec<(String, Retained<AnyObject>)> = urls
                .iter()
                .filter_map(|url| Some((url_string(url)?, any(url.retain()))))
                .collect();
            let names = sorted(offered.iter().map(|(name, _)| name.clone()));
            self.ask(context, tab, ExtensionQuestion::Urls(names), offered, handler);
        }

        #[method(webExtensionController:promptForPermissionMatchPatterns:inTab:forExtensionContext:completionHandler:)]
        fn prompt_for_patterns(
            &self,
            _controller: &AnyObject,
            patterns: &NSSet<AnyObject>,
            tab: Option<&AnyObject>,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut AnyObject, *mut AnyObject)>,
        ) {
            let offered: Vec<(String, Retained<AnyObject>)> = patterns
                .iter()
                .map(|pattern| (pattern_string(pattern), retain_any(pattern)))
                .collect();
            let names = sorted(offered.iter().map(|(name, _)| name.clone()));
            self.ask(context, tab, ExtensionQuestion::Patterns(names), offered, handler);
        }

        #[method(webExtensionController:didUpdateAction:forExtensionContext:)]
        fn did_update_action(&self, _controller: &AnyObject, action: &AnyObject, context: &AnyObject) {
            let Some(id) = self.extension_id(context) else {
                return;
            };
            // SAFETY: A property read of a live `WKWebExtensionAction`: a string.
            let text: Option<Retained<NSString>> = unsafe { msg_send_id![action, badgeText] };
            self.ivars().shared.push(Event::ExtensionBadge {
                id,
                profile: self.ivars().profile.clone(),
                text: text.map(|text| text.to_string()).unwrap_or_default(),
            });
        }

        #[method(webExtensionController:presentPopupForAction:forExtensionContext:completionHandler:)]
        fn present_popup(
            &self,
            _controller: &AnyObject,
            _action: &AnyObject,
            context: &AnyObject,
            handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            if let Some(id) = self.extension_id(context) {
                self.ivars().shared.push(Event::ExtensionPopupWanted {
                    id,
                    profile: self.ivars().profile.clone(),
                });
            }
            handler.call((std::ptr::null_mut(),));
        }
    }
);

impl ExtDelegate {
    fn new(
        mtm: MainThreadMarker,
        profile: &str,
        shared: Rc<Shared>,
        window: Retained<ExtWindow>,
    ) -> Retained<ExtDelegate> {
        let this = mtm.alloc::<ExtDelegate>().set_ivars(ControllerIvars {
            profile: profile.to_owned(),
            shared,
            window,
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }

    /// The id the host gave the extension of `context`.
    fn extension_id(&self, context: &AnyObject) -> Option<String> {
        // SAFETY: A property read of a live context: a string.
        let unique: Retained<NSString> = unsafe { msg_send_id![context, uniqueIdentifier] };
        let ids = self.ivars().shared.ext.ids.borrow();
        ids.get(&unique.to_string()).cloned()
    }

    fn open_tab(&self, context: &AnyObject, url: Option<String>, active: bool, wait: TabRequest) {
        let shared = &self.ivars().shared;
        let Some(id) = self.extension_id(context) else {
            refuse_tab(wait);
            return;
        };
        let request = shared.next_request.get();
        shared.next_request.set(request + 1);
        shared.ext.tab_requests.borrow_mut().insert(request, wait);
        shared.push(Event::ExtensionOpenTab {
            request,
            id,
            profile: self.ivars().profile.clone(),
            url,
            active,
        });
    }

    fn ask(
        &self,
        context: &AnyObject,
        tab: Option<&AnyObject>,
        question: ExtensionQuestion,
        offered: Vec<(String, Retained<AnyObject>)>,
        handler: &block2::Block<dyn Fn(*mut AnyObject, *mut AnyObject)>,
    ) {
        let shared = &self.ivars().shared;
        let ask = ExtAsk {
            block: handler.copy(),
            offered,
        };
        let Some(id) = self.extension_id(context) else {
            ask.answer(&[]);
            return;
        };
        let request = shared.next_request.get();
        shared.next_request.set(request + 1);
        shared.ext.asks.borrow_mut().insert(request, ask);
        shared.push(Event::ExtensionAsk {
            request,
            id,
            profile: self.ivars().profile.clone(),
            view: tab.and_then(tab_view),
            question,
        });
    }
}

impl ExtAsk {
    /// Call the handler with the offered things named in `allowed`, and no expiration.
    fn answer(self, allowed: &[String]) {
        let chosen: Vec<Retained<AnyObject>> = self
            .offered
            .into_iter()
            .filter(|(name, _)| allowed.contains(name))
            .map(|(_, object)| object)
            .collect();
        let array = NSArray::from_vec(chosen);
        // SAFETY: `+[NSSet setWithArray:]` takes an array and returns a new set.
        let set: Retained<AnyObject> =
            unsafe { msg_send_id![objc2::class!(NSSet), setWithArray: &*array] };
        self.block
            .call((Retained::as_ptr(&set).cast_mut(), std::ptr::null_mut()));
    }
}

/// Another reference to `object`.
fn retain_any(object: &AnyObject) -> Retained<AnyObject> {
    // SAFETY: `object` is a live object; retaining it is valid and the pointer is not null.
    unsafe { Retained::retain((object as *const AnyObject).cast_mut()) }
        .expect("a reference is not null")
}

/// Tell WebKit that no tab was made for a request.
fn refuse_tab(wait: TabRequest) {
    let error = || {
        // SAFETY: A generated constructor with a live domain string and no user info.
        unsafe { NSError::errorWithDomain_code_userInfo(&NSString::from_str("edom"), 1, None) }
    };
    match wait {
        TabRequest::Tab(block) => {
            let error = error();
            block.call((std::ptr::null_mut(), Retained::as_ptr(&error).cast_mut()));
        }
        TabRequest::Done(block) => {
            let error = error();
            block.call((Retained::as_ptr(&error).cast_mut(),));
        }
        TabRequest::Nothing => {}
    }
}

/// The `localizedDescription` of an error of WebKit's extension classes. They are
/// `WKNSError`s, proxies that forward the message, so objc2's debug check finds no method
/// of that name on their class and a `msg_send!` would panic in a debug build: the message
/// is sent with `objc_msgSend` itself.
fn error_text(error: &NSError) -> String {
    type Send = unsafe extern "C" fn(*const NSError, objc2::runtime::Sel) -> *mut NSString;
    // SAFETY: `localizedDescription` takes no argument and returns an `NSString`, for every
    // `NSError` and every proxy of one; `objc_msgSend` is called through a pointer of that
    // type, as the runtime requires. The string is not owned by the caller; it is
    // retained while it is copied.
    unsafe {
        let send: Send = std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C" fn());
        let text = send(error, objc2::sel!(localizedDescription));
        Retained::retain(text)
            .map(|text| text.to_string())
            .unwrap_or_default()
    }
}

/// The `code` of an error of WebKit's extension classes (see [`error_text`]).
fn error_code(error: &NSError) -> isize {
    type Send = unsafe extern "C" fn(*const NSError, objc2::runtime::Sel) -> isize;
    // SAFETY: `code` takes no argument and returns an `NSInteger`; as in `error_text`.
    unsafe {
        let send: Send = std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C" fn());
        send(error, objc2::sel!(code))
    }
}

/// The `string` of a `WKWebExtensionMatchPattern`.
fn pattern_string(pattern: &AnyObject) -> String {
    // SAFETY: A property read of a live match pattern: a string.
    let text: Retained<NSString> = unsafe { msg_send_id![pattern, string] };
    text.to_string()
}

fn sorted(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut names: Vec<String> = names.collect();
    names.sort();
    names.dedup();
    names
}

/// The strings of a set of strings, sorted.
fn string_set(set: &AnyObject) -> Vec<String> {
    // SAFETY: The caller passes a live `NSSet` of `NSString`s.
    let set = unsafe { &*(set as *const AnyObject).cast::<NSSet<NSString>>() };
    sorted(set.iter().map(|name| name.to_string()))
}

/// The strings of a set of match patterns, sorted.
fn pattern_set(set: &AnyObject) -> Vec<String> {
    // SAFETY: The caller passes a live `NSSet` of match patterns.
    let set = unsafe { &*(set as *const AnyObject).cast::<NSSet<AnyObject>>() };
    sorted(set.iter().map(pattern_string))
}

/// What WebKit read of the extension `extension` (a live `WKWebExtension`).
fn extension_info(extension: &AnyObject) -> ExtensionInfo {
    let text = |name: Option<Retained<NSString>>| name.map(|n| n.to_string()).unwrap_or_default();
    // SAFETY: Property reads of a live `WKWebExtension`, with the types of its header:
    // nullable strings, sets of strings and of match patterns, an array of errors and a
    // dictionary. `objectForKey:` returns an object or nil. `UUID` is `+[NSUUID UUID]`.
    unsafe {
        let name: Option<Retained<NSString>> = msg_send_id![extension, displayName];
        let version: Option<Retained<NSString>> = msg_send_id![extension, displayVersion];
        let permissions: Retained<AnyObject> = msg_send_id![extension, requestedPermissions];
        let optional: Retained<AnyObject> = msg_send_id![extension, optionalPermissions];
        let patterns: Retained<AnyObject> = msg_send_id![extension, allRequestedMatchPatterns];
        let optional_patterns: Retained<AnyObject> =
            msg_send_id![extension, optionalPermissionMatchPatterns];
        let errors: Retained<NSArray<NSError>> = msg_send_id![extension, errors];
        let manifest: Retained<NSDictionary<NSString, AnyObject>> =
            msg_send_id![extension, manifest];
        let action = ["action", "browser_action", "page_action"]
            .iter()
            .any(|key| {
                let found: Option<Retained<AnyObject>> =
                    msg_send_id![&*manifest, objectForKey: &*NSString::from_str(key)];
                found.is_some()
            });
        let uuid: Retained<AnyObject> = msg_send_id![objc2::class!(NSUUID), UUID];
        let uuid: Retained<NSString> = msg_send_id![&*uuid, UUIDString];
        ExtensionInfo {
            name: text(name),
            version: text(version),
            permissions: string_set(&permissions),
            patterns: pattern_set(&patterns),
            optional_permissions: string_set(&optional),
            optional_patterns: pattern_set(&optional_patterns),
            action,
            errors: errors.iter().map(error_text).collect(),
            fresh_id: uuid.to_string().to_ascii_lowercase(),
        }
    }
}

/// One profile's extension controller and what goes with it.
struct Controller {
    controller: Retained<AnyObject>,
    _delegate: Retained<ExtDelegate>,
    window: Retained<ExtWindow>,
}

/// The extension popup shown over the page.
struct ShownPopup {
    id: String,
    /// The page it was opened for.
    view: ViewId,
    action: Retained<AnyObject>,
    web_view: Retained<WKWebView>,
    clip: Retained<NSView>,
}

/// The extension side of the web views.
#[derive(Default)]
struct Extensions {
    /// [`WebViews::enable_extensions`] was called and WebKit has the classes.
    on: bool,
    /// The profile whose controller keeps its extensions' data on disk, and the
    /// identifier WebKit keeps it under.
    persistent: Option<(String, String)>,
    /// Profiles whose window is private.
    private: Vec<String>,
    controllers: HashMap<String, Controller>,
    /// The profile whose window was last focused.
    focused: Option<String>,
    /// Extensions WebKit has read, by id.
    opened: HashMap<String, Retained<AnyObject>>,
    /// Loaded contexts, by (id, profile).
    contexts: HashMap<(String, String), Retained<AnyObject>>,
    /// The tab of every page view that has a controller.
    tabs: HashMap<ViewId, Retained<ExtTab>>,
    popup: Option<ShownPopup>,
}

/// Whether this macOS has WebKit's web extension classes (15.4 and later).
pub fn extensions_supported() -> bool {
    AnyClass::get("WKWebExtensionController").is_some()
        && AnyClass::get("WKWebExtensionControllerConfiguration").is_some()
}

impl WebViews {
    /// Host Safari web extensions from now on: every view made after this call is a tab
    /// of its profile's extension controller, made the first time a view of the profile
    /// is. `persistent` names the profile whose controller keeps extension data on disk
    /// and the UUID WebKit keeps it under (`WKWebExtensionControllerConfiguration
    /// configurationWithIdentifier:`); every other controller keeps it in memory. The
    /// windows of `private` profiles say they are private. Does nothing where WebKit has
    /// no extensions. Call it before the first [`WebViews::create`].
    pub fn enable_extensions(&mut self, persistent: Option<(&str, &str)>, private: &[&str]) {
        if !extensions_supported() {
            return;
        }
        self.ext.on = true;
        self.ext.persistent = persistent.map(|(profile, id)| (profile.to_owned(), id.to_owned()));
        self.ext.private = private
            .iter()
            .map(|profile| (*profile).to_owned())
            .collect();
    }

    /// The controller of `profile`, made (with the profile's store as its default store,
    /// so that content scripts are injected into the profile's views) the first time.
    fn extension_controller(&mut self, profile: &str) -> Option<Retained<AnyObject>> {
        if !self.ext.on {
            return None;
        }
        if let Some(found) = self.ext.controllers.get(profile) {
            return Some(found.controller.clone());
        }
        let store = self.profile(profile).store.clone();
        let mtm = self.mtm;
        let private = self.ext.private.iter().any(|name| name == profile);
        let persistent = self
            .ext
            .persistent
            .as_ref()
            .filter(|(name, _)| name == profile)
            .and_then(|(_, id)| NSUUID::from_string(&NSString::from_str(id)));
        let window = ExtWindow::new(mtm, private);
        let delegate = ExtDelegate::new(mtm, profile, self.shared.clone(), window.clone());
        // SAFETY: Messages of `WKWebExtensionControllerConfiguration.h` and
        // `WKWebExtensionController.h`, whose classes `extensions_supported` found: class
        // constructors returning a configuration, a setter taking a data store,
        // `initWithConfiguration:` taking the configuration, a weak `delegate` setter
        // (the `Controller` keeps the delegate), and `didOpenWindow:` / `didFocusWindow:`
        // taking a window object.
        let controller = unsafe {
            let class = AnyClass::get("WKWebExtensionControllerConfiguration")?;
            let configuration: Retained<AnyObject> = match &persistent {
                Some(uuid) => msg_send_id![class, configurationWithIdentifier: &**uuid],
                None => msg_send_id![class, nonPersistentConfiguration],
            };
            let _: () = msg_send![&*configuration, setDefaultWebsiteDataStore: &*store];
            let class = AnyClass::get("WKWebExtensionController")?;
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![class, alloc];
            let controller: Retained<AnyObject> =
                msg_send_id![allocated, initWithConfiguration: &*configuration];
            let _: () = msg_send![&*controller, setDelegate: &*delegate];
            let _: () = msg_send![&*controller, didOpenWindow: &*window];
            if self.ext.focused.is_none() {
                let _: () = msg_send![&*controller, didFocusWindow: &*window];
            }
            controller
        };
        if self.ext.focused.is_none() {
            self.ext.focused = Some(profile.to_owned());
        }
        self.ext.controllers.insert(
            profile.to_owned(),
            Controller {
                controller: controller.clone(),
                _delegate: delegate,
                window,
            },
        );
        Some(controller)
    }

    /// Make `view` a tab of its profile's controller, if the profile has one.
    fn add_tab(&mut self, view: ViewId, web_view: &WKWebView) {
        if !self.ext.on || self.ext.tabs.contains_key(&view) {
            return;
        }
        let Some(profile) = self.profiles.of.get(&view).cloned() else {
            return;
        };
        let Some(controller) = self.extension_controller(&profile) else {
            return;
        };
        let window = self.ext.controllers[&profile].window.clone();
        let tab = ExtTab::new(
            self.mtm,
            view,
            &profile,
            web_view.retain(),
            window.clone(),
            self.shared.clone(),
        );
        window.ivars().tabs.borrow_mut().push(tab.clone());
        // SAFETY: `didOpenTab:` of a live controller, with a tab object.
        unsafe {
            let _: () = msg_send![&*controller, didOpenTab: &*tab];
        }
        self.ext.tabs.insert(view, tab);
    }

    /// The view `view` is going: its tab closes.
    fn forget_tab(&mut self, view: ViewId) {
        let Some(tab) = self.ext.tabs.remove(&view) else {
            return;
        };
        let window = tab.ivars().window.clone();
        window
            .ivars()
            .tabs
            .borrow_mut()
            .retain(|other| !std::ptr::eq(&**other, &*tab));
        let was_active = window
            .ivars()
            .active
            .borrow()
            .as_ref()
            .is_some_and(|active| std::ptr::eq(&**active, &*tab));
        if was_active {
            *window.ivars().active.borrow_mut() = None;
        }
        if let Some(found) = self.ext.controllers.get(&tab.ivars().profile) {
            // SAFETY: `didCloseTab:windowIsClosing:` of a live controller, with the tab
            // it was told about and a BOOL.
            unsafe {
                let _: () = msg_send![
                    &*found.controller,
                    didCloseTab: &*tab,
                    windowIsClosing: false
                ];
            }
        }
        if self
            .ext
            .popup
            .as_ref()
            .is_some_and(|popup| popup.view == view)
        {
            self.close_extension_popup();
        }
    }

    /// Make an extension page view: `url` is a `webkit-extension:` URL of an extension
    /// started in `profile`, and the view is made from its context's configuration, as
    /// WebKit requires, with no script of edom's. Returns false if no context serves the
    /// URL. The view then loads like any other ([`WebViews::load`]).
    pub fn create_extension_page(&mut self, view: ViewId, profile: &str, url: &str) -> bool {
        if self.views.contains_key(&view) {
            return true;
        }
        if self.profile_closed(profile) {
            return false;
        }
        let Some(controller) = self.extension_controller(profile) else {
            return false;
        };
        let mtm = self.mtm;
        // SAFETY: `URLWithString:` takes any string; `extensionContextForURL:` of a live
        // controller takes a URL and returns a context or nil; `webViewConfiguration` of
        // a context returns a configuration or nil, a copy of its own; the web view is
        // made from it on the main thread.
        let web_view = unsafe {
            let Some(parsed) = NSURL::URLWithString(&NSString::from_str(url)) else {
                return false;
            };
            let context: Option<Retained<AnyObject>> =
                msg_send_id![&*controller, extensionContextForURL: &*parsed];
            let Some(context) = context else {
                return false;
            };
            let configuration: Option<Retained<WKWebViewConfiguration>> =
                msg_send_id![&*context, webViewConfiguration];
            let Some(configuration) = configuration else {
                return false;
            };
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
            WKWebView::initWithFrame_configuration(mtm.alloc(), frame, &configuration)
        };
        self.profiles.of.insert(view, profile.to_owned());
        let delegate = Delegate::new(
            mtm,
            view,
            self.shared.clone(),
            String::new(),
            profile.to_owned(),
        );
        set_up(&web_view, &delegate, view, self.config.inspectable);
        self.install(view, web_view, delegate);
        true
    }

    /// Ask WebKit to read the extension at `path`: an app extension bundle (`.appex`) or
    /// a directory with a `manifest.json`. Answers with [`Event::ExtensionOpened`]. The
    /// caller has checked the bundle's signature ([`verify_code_signature`]).
    pub fn open_extension(&mut self, id: &str, path: &Path) {
        let shared = self.shared.clone();
        let fail = |message: String| {
            shared.push(Event::ExtensionOpened {
                id: id.to_owned(),
                result: Err(message),
            });
        };
        if !self.ext.on {
            return fail("this WebKit has no web extensions (macOS 15.4 or later)".to_owned());
        }
        let Some(class) = AnyClass::get("WKWebExtension") else {
            return fail("this WebKit has no web extensions".to_owned());
        };
        let name = id.to_owned();
        let arrived = self.shared.clone();
        let block = RcBlock::new(move |extension: *mut AnyObject, error: *mut NSError| {
            // SAFETY: WebKit passes a live extension or nil, and an error or nil, valid
            // for the call; `retain` keeps the extension past it.
            let result = match unsafe { (Retained::retain(extension), error.as_ref()) } {
                (Some(extension), _) => {
                    let info = extension_info(&extension);
                    arrived
                        .ext
                        .opened
                        .borrow_mut()
                        .push((name.clone(), extension));
                    Ok(info)
                }
                // SAFETY: A property read of a live error.
                (None, Some(error)) => Err(error_text(error)),
                (None, None) => Err("WebKit read nothing".to_owned()),
            };
            arrived.push(Event::ExtensionOpened {
                id: name.clone(),
                result,
            });
        });
        let file = NSString::from_str(&path.to_string_lossy());
        let bundle_like = path.join("Contents/Info.plist").is_file();
        // SAFETY: `fileURLWithPath:` and `bundleWithURL:` are generated bindings with live
        // strings and URLs; the class methods of `WKWebExtension.h` take a bundle or a
        // directory URL and a completion handler, which WebKit copies and calls once, on
        // the main thread.
        unsafe {
            let url = NSURL::fileURLWithPath(&file);
            if bundle_like {
                let Some(bundle) = objc2_foundation::NSBundle::bundleWithURL(&url) else {
                    return fail(format!("{} is not a bundle", path.display()));
                };
                let _: () = msg_send![
                    class,
                    extensionWithAppExtensionBundle: &*bundle,
                    completionHandler: &*block
                ];
            } else {
                let _: () = msg_send![
                    class,
                    extensionWithResourceBaseURL: &*url,
                    completionHandler: &*block
                ];
            }
        }
    }

    /// Keep the extensions WebKit has read.
    fn keep_opened_extensions(&mut self) {
        let opened = std::mem::take(&mut *self.shared.ext.opened.borrow_mut());
        for (id, extension) in opened {
            self.ext.opened.insert(id, extension);
        }
    }

    /// Load the extension `id` (read with [`WebViews::open_extension`]) in `profile`'s
    /// controller with `grants`, and start its background content. A private profile's
    /// context is given access to private data: the host starts an extension there only
    /// when the owner said so. Answers with [`Event::ExtensionStarted`].
    pub fn start_extension(&mut self, id: &str, profile: &str, grants: &ExtensionGrants) {
        let shared = self.shared.clone();
        let fail = |message: String| {
            shared.push(Event::ExtensionStarted {
                id: id.to_owned(),
                profile: profile.to_owned(),
                result: Err(message),
            });
        };
        let key = (id.to_owned(), profile.to_owned());
        if self.ext.contexts.contains_key(&key) {
            return;
        }
        let Some(extension) = self.ext.opened.get(id).cloned() else {
            return fail("the extension was not read".to_owned());
        };
        let Some(controller) = self.extension_controller(profile) else {
            return fail("this WebKit has no web extensions".to_owned());
        };
        let private = self.ext.private.iter().any(|name| name == profile);
        let unique = grants.unique_id.to_ascii_lowercase();
        if unique.is_empty() || !unique.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return fail("the extension has no identifier".to_owned());
        }
        let Some(class) = AnyClass::get("WKWebExtensionContext") else {
            return fail("this WebKit has no web extension contexts".to_owned());
        };
        let pattern_class = AnyClass::get("WKWebExtensionMatchPattern");
        let mut error: *mut NSError = std::ptr::null_mut();
        // SAFETY: Messages of `WKWebExtensionContext.h` and `WKWebExtensionController.h`
        // with the types of the header: `contextForExtension:` takes the extension; the
        // setters take strings, URLs, BOOLs, `NSInteger` statuses and match patterns
        // (`matchPatternWithString:` returns one or nil); `loadExtensionContext:error:`
        // takes the context and a pointer to an error pointer, which it sets or leaves
        // null.
        let loaded: bool = unsafe {
            let context: Retained<AnyObject> =
                msg_send_id![class, contextForExtension: &*extension];
            let _: () = msg_send![&*context, setUniqueIdentifier: &*NSString::from_str(&unique)];
            if let Some(base) = NSURL::URLWithString(&NSString::from_str(&format!(
                "webkit-extension://{unique}/"
            ))) {
                let _: () = msg_send![&*context, setBaseURL: &*base];
            }
            let _: () = msg_send![&*context, setInspectable: self.config.inspectable];
            let _: () = msg_send![&*context, setHasAccessToPrivateData: private];
            for (names, status) in [
                (&grants.granted_permissions, GRANTED_EXPLICITLY),
                (&grants.denied_permissions, DENIED_EXPLICITLY),
            ] {
                for name in names {
                    let _: () = msg_send![
                        &*context,
                        setPermissionStatus: status,
                        forPermission: &*NSString::from_str(name)
                    ];
                }
            }
            if let Some(pattern_class) = pattern_class {
                for (patterns, status) in [
                    (&grants.granted_patterns, GRANTED_EXPLICITLY),
                    (&grants.denied_patterns, DENIED_EXPLICITLY),
                ] {
                    for text in patterns {
                        let pattern: Option<Retained<AnyObject>> = msg_send_id![
                            pattern_class,
                            matchPatternWithString: &*NSString::from_str(text)
                        ];
                        if let Some(pattern) = pattern {
                            let _: () = msg_send![
                                &*context,
                                setPermissionStatus: status,
                                forMatchPattern: &*pattern
                            ];
                        }
                    }
                }
            }
            self.shared
                .ext
                .ids
                .borrow_mut()
                .insert(unique.clone(), id.to_owned());
            let ok: bool =
                msg_send![&*controller, loadExtensionContext: &*context, error: &mut error];
            if ok {
                self.ext.contexts.insert(key.clone(), context);
            }
            ok
        };
        if !loaded {
            // SAFETY: The error WebKit set, or null.
            let message = unsafe { error.as_ref() }
                .map(error_text)
                .unwrap_or_else(|| "WebKit would not load it".to_owned());
            return fail(message);
        }
        let Some(context) = self.ext.contexts.get(&key).cloned() else {
            return;
        };
        let (name, place) = (id.to_owned(), profile.to_owned());
        let block = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: WebKit passes a live error or nil, valid for the call.
            let result = match unsafe { error.as_ref() } {
                None => Ok(()),
                Some(error) if error_code(error) == NO_BACKGROUND_CONTENT => Ok(()),
                Some(error) => Err(error_text(error)),
            };
            shared.push(Event::ExtensionStarted {
                id: name.clone(),
                profile: place.clone(),
                result,
            });
        });
        // SAFETY: `loadBackgroundContentWithCompletionHandler:` of a loaded context; WebKit
        // copies the block and calls it once on the main thread.
        unsafe {
            let _: () = msg_send![&*context, loadBackgroundContentWithCompletionHandler: &*block];
        }
    }

    /// Unload the extension `id` from `profile`'s controller, or from every controller.
    pub fn stop_extension(&mut self, id: &str, profile: Option<&str>) {
        let keys: Vec<(String, String)> = self
            .ext
            .contexts
            .keys()
            .filter(|(ext, place)| ext == id && profile.is_none_or(|wanted| wanted == place))
            .cloned()
            .collect();
        if self.ext.popup.as_ref().is_some_and(|popup| popup.id == id) {
            self.close_extension_popup();
        }
        for key in keys {
            let Some(context) = self.ext.contexts.remove(&key) else {
                continue;
            };
            if let Some(found) = self.ext.controllers.get(&key.1) {
                let mut error: *mut NSError = std::ptr::null_mut();
                // SAFETY: `unloadExtensionContext:error:` of a live controller, with a
                // context it loaded and a pointer to an error pointer.
                unsafe {
                    let _: bool = msg_send![
                        &*found.controller,
                        unloadExtensionContext: &*context,
                        error: &mut error
                    ];
                }
            }
        }
        if profile.is_none() {
            self.ext.opened.remove(id);
        }
    }

    /// Answer an [`Event::ExtensionOpenTab`]: the tab of `view` was made for it, or
    /// `None` if none was.
    pub fn complete_tab_request(&mut self, request: u64, view: Option<ViewId>) {
        let Some(wait) = self.shared.ext.tab_requests.borrow_mut().remove(&request) else {
            return;
        };
        let tab = view.and_then(|view| self.ext.tabs.get(&view)).cloned();
        match (wait, tab) {
            (TabRequest::Tab(block), Some(tab)) => {
                let tab = Retained::as_ptr(&tab).cast_mut().cast::<AnyObject>();
                block.call((tab, std::ptr::null_mut()));
            }
            (TabRequest::Done(block), Some(_)) => block.call((std::ptr::null_mut(),)),
            (wait, _) => refuse_tab(wait),
        }
    }

    /// Answer an [`Event::ExtensionAsk`] with what is allowed of what was asked for.
    pub fn answer_extension(&mut self, request: u64, allowed: &[String]) {
        let ask = self.shared.ext.asks.borrow_mut().remove(&request);
        if let Some(ask) = ask {
            ask.answer(allowed);
        }
    }

    /// The tab of `view` is the one shown: tell its controller, and that its window has
    /// the focus if another profile's had it.
    pub fn activate_tab(&mut self, view: ViewId) {
        let Some(tab) = self.ext.tabs.get(&view).cloned() else {
            return;
        };
        let profile = tab.ivars().profile.clone();
        let Some(found) = self.ext.controllers.get(&profile) else {
            return;
        };
        let window = &found.window;
        let previous = window.ivars().active.borrow_mut().replace(tab.clone());
        if previous
            .as_ref()
            .is_some_and(|previous| std::ptr::eq(&**previous, &*tab))
        {
            return;
        }
        if let Some(previous) = &previous {
            previous.ivars().selected.set(false);
        }
        tab.ivars().selected.set(true);
        let previous_ptr: *const AnyObject =
            previous.as_ref().map_or(std::ptr::null(), |previous| {
                Retained::as_ptr(previous).cast::<AnyObject>()
            });
        // SAFETY: `didActivateTab:previousActiveTab:` takes a tab and a nullable tab; the
        // previous one is kept alive by `previous` for the call. `didFocusWindow:` takes
        // a window.
        unsafe {
            let _: () = msg_send![
                &*found.controller,
                didActivateTab: &*tab,
                previousActiveTab: previous_ptr
            ];
            if self.ext.focused.as_deref() != Some(profile.as_str()) {
                let _: () = msg_send![&*found.controller, didFocusWindow: &**window];
            }
        }
        self.ext.focused = Some(profile);
    }

    /// The page of `view` has a new URL, title or loading state: tell its controller
    /// (`tabs.onUpdated`).
    pub fn tab_changed(&mut self, view: ViewId, url: bool, title: bool, loading: bool) {
        let Some(tab) = self.ext.tabs.get(&view) else {
            return;
        };
        let Some(found) = self.ext.controllers.get(&tab.ivars().profile) else {
            return;
        };
        let mut properties = 0;
        for (on, bit) in [(url, TAB_URL), (title, TAB_TITLE), (loading, TAB_LOADING)] {
            if on {
                properties |= bit;
            }
        }
        if properties == 0 {
            return;
        }
        // SAFETY: `didChangeTabProperties:forTab:` takes an `NSUInteger` set of flags and
        // a tab the controller was told about.
        unsafe {
            let _: () = msg_send![
                &*found.controller,
                didChangeTabProperties: properties,
                forTab: &**tab
            ];
        }
    }

    /// Show the action popup of extension `id` for the page of `view`, over the top right
    /// corner of the window, and give it the keyboard. The host's key filter keeps giving
    /// it keys while [`EXTENSION_POPUP_VIEW`] is the view it names.
    pub fn show_extension_popup(&mut self, id: &str, view: ViewId) -> Result<(), String> {
        self.close_extension_popup();
        let tab = self
            .ext
            .tabs
            .get(&view)
            .cloned()
            .ok_or("the page is not a tab of an extension controller")?;
        let key = (id.to_owned(), tab.ivars().profile.clone());
        let context = self
            .ext
            .contexts
            .get(&key)
            .cloned()
            .ok_or("the extension does not run in this profile")?;
        let mtm = self.mtm;
        // SAFETY: `actionForTab:` of a loaded context takes a tab and returns an action or
        // nil; `popupWebView` of an action returns a web view or nil, which WebKit made
        // and loads. Then generated bindings on live views on the main thread.
        let (action, web_view, clip) = unsafe {
            let action: Option<Retained<AnyObject>> = msg_send_id![&*context, actionForTab: &*tab];
            let action = action.ok_or("the extension has no action")?;
            let web_view: Option<Retained<WKWebView>> = msg_send_id![&*action, popupWebView];
            let web_view = web_view.ok_or("the extension has no popup")?;
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
            let clip = NSView::initWithFrame(mtm.alloc(), frame);
            clip.setWantsLayer(true);
            web_view.removeFromSuperview();
            clip.addSubview(&web_view);
            self.host.addSubview(&clip);
            (action, web_view, clip)
        };
        set_tag(&web_view, EXTENSION_POPUP_VIEW);
        self.ext.popup = Some(ShownPopup {
            id: id.to_owned(),
            view,
            action,
            web_view,
            clip,
        });
        self.place_extension_popup();
        self.focus(Some(EXTENSION_POPUP_VIEW));
        Ok(())
    }

    /// Put the popup at the top right of the window, as big as it fits.
    pub fn place_extension_popup(&mut self) {
        let Some(popup) = &self.ext.popup else {
            return;
        };
        // SAFETY: Property reads and frame setters of live views on the main thread.
        unsafe {
            let bounds = self.host.bounds().size;
            let width = POPUP_SIZE.0.min(bounds.width - 16.0).max(100.0);
            let height = POPUP_SIZE.1.min(bounds.height - 48.0).max(100.0);
            let x = (bounds.width - width - 8.0).max(0.0);
            let top = 32.0;
            let y = if self.host.isFlipped() {
                top
            } else {
                bounds.height - top - height
            };
            let outer = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
            if popup.clip.frame() != outer {
                popup.clip.setFrame(outer);
            }
            let inner = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
            if popup.web_view.frame() != inner {
                popup.web_view.setFrame(inner);
            }
        }
    }

    /// Take the popup away, if one is shown.
    pub fn close_extension_popup(&mut self) {
        let Some(popup) = self.ext.popup.take() else {
            return;
        };
        let focused = self.window.firstResponder().and_then(|r| web_view_tag(&r));
        // SAFETY: `closePopup` of a live action; generated bindings on live views.
        unsafe {
            let _: () = msg_send![&*popup.action, closePopup];
            popup.web_view.removeFromSuperview();
            popup.clip.removeFromSuperview();
        }
        if focused == Some(EXTENSION_POPUP_VIEW) {
            self.window.makeFirstResponder(Some(&self.host));
        }
    }

    /// Notice a popup the extension closed itself: its action has no popup view any more,
    /// or another one.
    fn check_extension_popup(&mut self) {
        let Some(popup) = &self.ext.popup else {
            return;
        };
        // SAFETY: A property read of a live action: a web view or nil. Reading it does
        // not make a new one while the popup is open.
        let shown: Option<Retained<WKWebView>> =
            unsafe { msg_send_id![&*popup.action, popupWebView] };
        // SAFETY: A property read of a live view.
        let in_place = unsafe { popup.web_view.superview() }.is_some();
        let same = shown
            .is_some_and(|shown| Retained::as_ptr(&shown) == Retained::as_ptr(&popup.web_view));
        if !same || !in_place {
            self.close_extension_popup();
            self.shared.push(Event::ExtensionPopupClosed);
        }
    }

    /// The popup shown: its extension, its page's URL, its frame (x, y, width, height in
    /// points from the window's top-left corner) and whether it has the keyboard. For
    /// tests.
    pub fn extension_popup(&self) -> Option<(String, Option<String>, [f64; 4], bool)> {
        let popup = self.ext.popup.as_ref()?;
        let focused = self.window.firstResponder().and_then(|r| web_view_tag(&r));
        // SAFETY: Property reads of live views.
        unsafe {
            let frame = popup.clip.frame();
            let y = if self.host.isFlipped() {
                frame.origin.y
            } else {
                self.host.bounds().size.height - frame.origin.y - frame.size.height
            };
            Some((
                popup.id.clone(),
                popup.web_view.URL().and_then(|url| url_string(&url)),
                [frame.origin.x, y, frame.size.width, frame.size.height],
                focused == Some(EXTENSION_POPUP_VIEW),
            ))
        }
    }

    /// Refuse every request and question of the extensions that WebKit still waits on.
    fn refuse_extension_requests(&mut self) {
        let requests: Vec<TabRequest> = self
            .shared
            .ext
            .tab_requests
            .borrow_mut()
            .drain()
            .map(|(_, wait)| wait)
            .collect();
        for wait in requests {
            refuse_tab(wait);
        }
        let asks: Vec<ExtAsk> = self
            .shared
            .ext
            .asks
            .borrow_mut()
            .drain()
            .map(|(_, ask)| ask)
            .collect();
        for ask in asks {
            ask.answer(&[]);
        }
    }
}

// ----- code signatures ---------------------------------------------------------------------

/// The opaque structs behind `SecStaticCodeRef` and `SecRequirementRef`.
#[repr(C)]
struct SecStaticCode {
    _private: [u8; 0],
}
#[repr(C)]
struct SecRequirement {
    _private: [u8; 0],
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecCodeInfoTeamIdentifier: *const c_void;
    fn SecStaticCodeCreateWithPath(
        path: *const c_void,
        flags: u32,
        code: *mut *mut SecStaticCode,
    ) -> i32;
    fn SecStaticCodeCheckValidity(
        code: *mut SecStaticCode,
        flags: u32,
        requirement: *mut SecRequirement,
    ) -> i32;
    fn SecRequirementCreateWithString(
        text: *const c_void,
        flags: u32,
        requirement: *mut *mut SecRequirement,
    ) -> i32;
    fn SecCodeCopySigningInformation(
        code: *mut SecStaticCode,
        flags: u32,
        information: *mut *const c_void,
    ) -> i32;
}

/// `kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate`: what
/// `codesign --verify --deep --strict` checks.
const VERIFY_FLAGS: u32 = (1 << 0) | (1 << 3) | (1 << 4);
/// `kSecCSSigningInformation`.
const SIGNING_INFORMATION: u32 = 1 << 1;

/// Check the code signature of the bundle at `path` as `codesign --verify --deep
/// --strict` does, and say which team signed it: `Ok(Some(team))`, or `Ok(None)` for a
/// valid signature made ad hoc, which is accepted only with `allow_ad_hoc`. Without it the
/// signature must also chain to Apple (`anchor apple generic`: Developer ID, the App Store
/// or Apple Development) and name a team. Safe to call from any thread: the Security
/// framework's code-signing functions are, and nothing here touches AppKit or WebKit.
pub fn verify_code_signature(path: &Path, allow_ad_hoc: bool) -> Result<Option<String>, String> {
    objc2::rc::autoreleasepool(|_| {
        let file = NSString::from_str(&path.to_string_lossy());
        let mut code: *mut SecStaticCode = std::ptr::null_mut();
        // SAFETY: `fileURLWithPath:` is a generated constructor; an `NSURL` is toll-free
        // bridged to the `CFURLRef` `SecStaticCodeCreateWithPath` takes, and lives for
        // the call. The code object returned is ours and released below.
        let status = unsafe {
            let url = NSURL::fileURLWithPath(&file);
            SecStaticCodeCreateWithPath(Retained::as_ptr(&url).cast(), 0, &mut code)
        };
        if status != ERR_SEC_SUCCESS || code.is_null() {
            return Err(format!("not signed code ({})", status_message(status)));
        }
        let result = check_code(code, allow_ad_hoc);
        // SAFETY: Releasing the code object created above, once.
        unsafe { CFRelease(code.cast()) };
        result
    })
}

fn check_code(code: *mut SecStaticCode, allow_ad_hoc: bool) -> Result<Option<String>, String> {
    // SAFETY: `code` is a live static code object; a null requirement checks the signature
    // alone. The requirement made from a constant string (bridged `NSString`) is ours and
    // released after the check.
    let status = unsafe {
        if allow_ad_hoc {
            SecStaticCodeCheckValidity(code, VERIFY_FLAGS, std::ptr::null_mut())
        } else {
            let text = NSString::from_str("anchor apple generic");
            let mut requirement: *mut SecRequirement = std::ptr::null_mut();
            let made =
                SecRequirementCreateWithString(Retained::as_ptr(&text).cast(), 0, &mut requirement);
            if made != ERR_SEC_SUCCESS || requirement.is_null() {
                return Err(format!(
                    "the requirement could not be made ({})",
                    status_message(made)
                ));
            }
            let checked = SecStaticCodeCheckValidity(code, VERIFY_FLAGS, requirement);
            CFRelease(requirement.cast());
            checked
        }
    };
    if status != ERR_SEC_SUCCESS {
        return Err(format!(
            "its signature is not valid ({})",
            status_message(status)
        ));
    }
    let mut information: *const c_void = std::ptr::null();
    // SAFETY: `code` is live; the dictionary returned is ours (a `CFDictionaryRef`,
    // toll-free bridged to `NSDictionary`) and released below; the team identifier key is
    // the framework's constant string, and its value a string.
    let team = unsafe {
        let status = SecCodeCopySigningInformation(code, SIGNING_INFORMATION, &mut information);
        if status != ERR_SEC_SUCCESS || information.is_null() {
            return Err(format!(
                "its signature cannot be read ({})",
                status_message(status)
            ));
        }
        let dictionary = &*information.cast::<NSDictionary<NSString, AnyObject>>();
        let key = &*kSecCodeInfoTeamIdentifier.cast::<NSString>();
        let team: Option<Retained<AnyObject>> = msg_send_id![dictionary, objectForKey: key];
        let team = team.map(|team| (*Retained::as_ptr(&team).cast::<NSString>()).to_string());
        CFRelease(information);
        team
    };
    match team {
        Some(team) if !team.is_empty() => Ok(Some(team)),
        _ if allow_ad_hoc => Ok(None),
        _ => Err("it is signed by no team".to_owned()),
    }
}

/// The Safari web extensions of the applications in `dirs` (`*.app/Contents/PlugIns/
/// *.appex` whose `NSExtensionPointIdentifier` is `com.apple.Safari.web-extension`), each
/// with its signature checked ([`verify_code_signature`]). Safe to call from any thread:
/// it reads directories and property lists and checks signatures, and touches no AppKit
/// or WebKit object.
pub fn find_web_extensions(dirs: &[PathBuf], allow_ad_hoc: bool) -> Vec<FoundExtension> {
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut apps: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
            .collect();
        apps.sort();
        for app in apps {
            let Ok(plugins) = std::fs::read_dir(app.join("Contents/PlugIns")) else {
                continue;
            };
            let mut appexes: Vec<PathBuf> = plugins
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "appex"))
                .collect();
            appexes.sort();
            for appex in appexes {
                if let Some(extension) = read_appex(&app, &appex, allow_ad_hoc) {
                    found.push(extension);
                }
            }
        }
    }
    found
}

/// The extension in the app extension bundle `appex`, if it is a Safari web extension.
fn read_appex(app: &Path, appex: &Path, allow_ad_hoc: bool) -> Option<FoundExtension> {
    let info = objc2::rc::autoreleasepool(|_| {
        let file = NSString::from_str(&appex.to_string_lossy());
        // SAFETY: Generated bindings with live strings; `bundleWithPath:` reads the
        // bundle's `Info.plist` and returns nil for anything that is not a bundle;
        // `objectForInfoDictionaryKey:` returns an object or nil, here a dictionary for
        // `NSExtension` and strings for the rest (checked with `isKindOfClass:`).
        unsafe {
            let bundle = objc2_foundation::NSBundle::bundleWithPath(&file)?;
            let string = |key: &str| -> Option<String> {
                let value = bundle.objectForInfoDictionaryKey(&NSString::from_str(key))?;
                let is_string: bool = msg_send![&*value, isKindOfClass: NSString::class()];
                is_string.then(|| (*Retained::as_ptr(&value).cast::<NSString>()).to_string())
            };
            let extension =
                bundle.objectForInfoDictionaryKey(&NSString::from_str("NSExtension"))?;
            let is_dictionary: bool =
                msg_send![&*extension, isKindOfClass: NSDictionary::<NSString, AnyObject>::class()];
            if !is_dictionary {
                return None;
            }
            let point: Option<Retained<AnyObject>> = msg_send_id![
                &*extension,
                objectForKey: &*NSString::from_str("NSExtensionPointIdentifier")
            ];
            let point = point?;
            let is_string: bool = msg_send![&*point, isKindOfClass: NSString::class()];
            if !is_string
                || (*Retained::as_ptr(&point).cast::<NSString>()).to_string()
                    != "com.apple.Safari.web-extension"
            {
                return None;
            }
            Some((
                string("CFBundleIdentifier")?,
                string("CFBundleDisplayName").or_else(|| string("CFBundleName")),
                string("CFBundleShortVersionString").unwrap_or_default(),
            ))
        }
    })?;
    let (bundle_id, name, version) = info;
    let app_name = app
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(FoundExtension {
        path: appex.to_owned(),
        name: name.unwrap_or_else(|| app_name.clone()),
        app: app_name,
        bundle_id,
        version,
        signature: verify_code_signature(appex, allow_ad_hoc),
    })
}

// ----- the Keychain (WV-0026, SEC-0063) -----------------------------------------------------

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecClass: *const c_void;
    static kSecClassGenericPassword: *const c_void;
    static kSecAttrService: *const c_void;
    static kSecAttrAccount: *const c_void;
    static kSecAttrLabel: *const c_void;
    static kSecAttrAccessible: *const c_void;
    static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: *const c_void;
    static kSecAttrSynchronizable: *const c_void;
    static kSecUseDataProtectionKeychain: *const c_void;
    static kSecUseKeychain: *const c_void;
    static kSecMatchSearchList: *const c_void;
    static kSecValueData: *const c_void;
    static kSecReturnData: *const c_void;
    static kSecReturnRef: *const c_void;
    static kSecMatchLimit: *const c_void;
    static kSecMatchLimitOne: *const c_void;
    static kSecACLAuthorizationDecrypt: *const c_void;
    fn SecItemCopyMatching(query: *const c_void, result: *mut *const c_void) -> i32;
    fn SecItemAdd(attributes: *const c_void, result: *mut *const c_void) -> i32;
    fn SecItemUpdate(query: *const c_void, attributes: *const c_void) -> i32;
    fn SecItemDelete(query: *const c_void) -> i32;
    fn SecCopyErrorMessageString(status: i32, reserved: *mut c_void) -> *const c_void;
    // The file-based keychains' access control lists. Deprecated since macOS 10.10 with no
    // replacement for these keychains, and still how they work.
    fn SecKeychainOpen(path: *const std::ffi::c_char, keychain: *mut *const c_void) -> i32;
    fn SecKeychainItemCopyAccess(item: *const c_void, access: *mut *const c_void) -> i32;
    fn SecAccessCopyMatchingACLList(access: *const c_void, tag: *const c_void) -> *const c_void;
    fn SecACLCopyContents(
        acl: *const c_void,
        applications: *mut *const c_void,
        description: *mut *const c_void,
        prompt: *mut u16,
    ) -> i32;
    fn SecTrustedApplicationCopyData(application: *const c_void, data: *mut *const c_void) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: *const c_void;
    static kCFBooleanFalse: *const c_void;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
}

const ERR_SEC_SUCCESS: i32 = 0;
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;
const ERR_SEC_PARAM: i32 = -50;

/// The service and account of the key of the cookie jars.
pub const KEYCHAIN_SERVICE: &str = "edom Safe Storage";
pub const KEYCHAIN_ACCOUNT: &str = "cookies";

/// A CoreFoundation object this code owns (made by a `Create` or `Copy` function),
/// released when dropped.
struct Owned(*const c_void);

impl Owned {
    /// `None` for NULL.
    fn new(object: *const c_void) -> Option<Owned> {
        // Not `then_some`, which would make (and drop) an `Owned` of NULL.
        if object.is_null() {
            None
        } else {
            Some(Owned(object))
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `Owned` is made only from a non-NULL object returned by a `Create` or
        // `Copy` function, which the caller owns; it is released exactly once, here.
        unsafe { CFRelease(self.0) }
    }
}

/// The bytes of a `CFDataRef`.
///
/// # Safety
///
/// `data` is a live `CFDataRef`.
unsafe fn data_bytes(data: *const c_void) -> Vec<u8> {
    // SAFETY: Upheld by the caller; the pointer and length are the data's own, valid while
    // it lives, and the bytes are copied out before it can go.
    unsafe {
        let length = CFDataGetLength(data).max(0) as usize;
        let start = CFDataGetBytePtr(data);
        if start.is_null() || length == 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(start, length).to_vec()
    }
}

/// One generic password of the login Keychain (or of the data protection keychain where
/// the program may use it): the key of the cookie jars ([`Keychain::edom`]), or another
/// item for a test. Used from any thread; a call may wait for the owner to answer a
/// Keychain prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keychain {
    service: String,
    account: String,
    /// A keychain file to use instead of the user's keychains (tests).
    file: Option<PathBuf>,
}

/// Where an item is looked for or put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keychains {
    /// The data protection keychain: needs a keychain-access-groups entitlement.
    DataProtection,
    /// The login keychain, whose items have an ACL naming the programs that may read them.
    File,
}

/// What a query is for: `kSecUseKeychain` names the keychain an item is added to,
/// `kSecMatchSearchList` the ones searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Add,
    Search,
}

/// A CoreFoundation constant as an object for a dictionary.
///
/// # Safety
///
/// `constant` is one of the framework's constant objects (`CFStringRef`, `CFBooleanRef`),
/// which live for the whole process and are toll-free bridged to Foundation objects.
unsafe fn constant(constant: *const c_void) -> Retained<AnyObject> {
    // SAFETY: Upheld by the caller: a live object; retaining a constant is harmless.
    unsafe { Retained::retain(constant as *mut AnyObject) }.expect("a framework constant")
}

/// A CoreFoundation constant string as a dictionary key.
///
/// # Safety
///
/// As for [`constant`], and it must be a `CFStringRef`.
unsafe fn key(constant: *const c_void) -> &'static NSString {
    // SAFETY: Upheld by the caller: a constant `CFStringRef`, bridged to `NSString`.
    unsafe { &*(constant as *const NSString) }
}

fn status_message(status: i32) -> String {
    // SAFETY: `SecCopyErrorMessageString` returns a new `CFStringRef` (or NULL) that the
    // caller owns; `Retained::from_raw` takes that ownership and releases it.
    let text = unsafe {
        Retained::from_raw(SecCopyErrorMessageString(status, std::ptr::null_mut()) as *mut NSString)
    };
    match text {
        Some(text) => format!("{text} ({status})"),
        None => format!("Keychain error {status}"),
    }
}

/// Whether `path` is a program of the system's that any process can run, so that an item
/// it may read is open to every process (`/usr/bin/security find-generic-password -w`).
fn system_tool(path: &str) -> bool {
    [
        "/usr/bin/",
        "/bin/",
        "/usr/sbin/",
        "/sbin/",
        "/usr/libexec/",
        "/System/",
    ]
    .iter()
    .any(|dir| path.starts_with(dir))
}

impl Keychain {
    pub fn new(service: &str, account: &str) -> Keychain {
        Keychain {
            service: service.to_owned(),
            account: account.to_owned(),
            file: None,
        }
    }

    /// The item named `service` and `account` in the keychain file at `file` only, never
    /// the user's keychains or the data protection keychain. For tests, against a keychain
    /// made for them (`security create-keychain`).
    pub fn in_file(service: &str, account: &str, file: &Path) -> Keychain {
        Keychain {
            file: Some(file.to_owned()),
            ..Keychain::new(service, account)
        }
    }

    /// The item that holds the key of the cookie jars.
    pub fn edom() -> Keychain {
        Keychain::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
    }

    /// The keychains this item may be in, in the order they are tried.
    fn keychains(&self) -> &'static [Keychains] {
        if self.file.is_some() {
            &[Keychains::File]
        } else {
            &[Keychains::DataProtection, Keychains::File]
        }
    }

    /// The keychain file of a test, opened.
    fn opened_file(&self) -> Result<Option<Retained<AnyObject>>, i32> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        let path = std::ffi::CString::new(file.as_os_str().as_encoded_bytes())
            .map_err(|_| ERR_SEC_PARAM)?;
        let mut keychain: *const c_void = std::ptr::null();
        // SAFETY: `path` is a NUL-terminated string that outlives the call, and `keychain`
        // a place for the answer, a `SecKeychainRef` the caller owns.
        let status = unsafe { SecKeychainOpen(path.as_ptr(), &mut keychain) };
        if status != ERR_SEC_SUCCESS {
            return Err(status);
        }
        // SAFETY: An owned `SecKeychainRef` (every CoreFoundation object is an Objective-C
        // object on macOS); the `Retained` releases it.
        Ok(unsafe { Retained::from_raw(keychain as *mut AnyObject) })
    }

    /// The attributes that name the item, plus `extra`, as a dictionary.
    fn query(
        &self,
        keychains: Keychains,
        usage: Use,
        extra: &[(*const c_void, Retained<AnyObject>)],
    ) -> Result<Retained<NSDictionary<NSString, AnyObject>>, i32> {
        let file = self.opened_file()?;
        // SAFETY: Every key and constant value is one of the Security framework's
        // constant `CFStringRef`s or a `CFBooleanRef`, live for the process.
        unsafe {
            let mut keys: Vec<&NSString> =
                vec![key(kSecClass), key(kSecAttrService), key(kSecAttrAccount)];
            let mut values = vec![
                constant(kSecClassGenericPassword),
                any(NSString::from_str(&self.service)),
                any(NSString::from_str(&self.account)),
            ];
            if keychains == Keychains::DataProtection {
                keys.push(key(kSecUseDataProtectionKeychain));
                values.push(constant(kCFBooleanTrue));
            }
            if let Some(file) = file {
                match usage {
                    Use::Add => {
                        keys.push(key(kSecUseKeychain));
                        values.push(file);
                    }
                    Use::Search => {
                        keys.push(key(kSecMatchSearchList));
                        values.push(any(NSArray::from_vec(vec![file])));
                    }
                }
            }
            for (name, value) in extra {
                keys.push(key(*name));
                values.push(value.clone());
            }
            Ok(NSDictionary::from_vec(&keys, values))
        }
    }

    fn copy_data(&self, keychains: Keychains) -> Result<Option<Vec<u8>>, i32> {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: Constants of the framework, as in `query`.
            let query = self.query(keychains, Use::Search, &unsafe {
                [
                    (kSecReturnData, constant(kCFBooleanTrue)),
                    (kSecMatchLimit, constant(kSecMatchLimitOne)),
                ]
            })?;
            let mut result: *const c_void = std::ptr::null();
            // SAFETY: `query` is a live dictionary (toll-free bridged to
            // `CFDictionaryRef`) and `result` a place for the answer, which with
            // `kSecReturnData` and one match is a `CFDataRef` the caller owns.
            let status =
                unsafe { SecItemCopyMatching(Retained::as_ptr(&query).cast(), &mut result) };
            match status {
                ERR_SEC_SUCCESS => {
                    let Some(data) = Owned::new(result) else {
                        return Ok(Some(Vec::new()));
                    };
                    // SAFETY: An owned `CFDataRef`, alive until `data` drops.
                    Ok(Some(unsafe { data_bytes(data.0) }))
                }
                ERR_SEC_ITEM_NOT_FOUND => Ok(None),
                other => Err(other),
            }
        })
    }

    /// What is wrong with the item's access control list, read without its secret (so
    /// without a prompt): programs other than the one that made it that may read it
    /// without asking, where edom never puts them. Any application at all, or a system
    /// tool any process can run (`/usr/bin/security`). `Err(ERR_SEC_ITEM_NOT_FOUND)` if
    /// there is no such item in the file keychains.
    fn access_problems(&self) -> Result<Vec<String>, i32> {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: Constants of the framework, as in `query`.
            let query = self.query(Keychains::File, Use::Search, &unsafe {
                [
                    (kSecReturnRef, constant(kCFBooleanTrue)),
                    (kSecMatchLimit, constant(kSecMatchLimitOne)),
                ]
            })?;
            let mut item: *const c_void = std::ptr::null();
            // SAFETY: As in `copy_data`; with `kSecReturnRef` the answer is a
            // `SecKeychainItemRef` the caller owns.
            let status = unsafe { SecItemCopyMatching(Retained::as_ptr(&query).cast(), &mut item) };
            if status != ERR_SEC_SUCCESS {
                return Err(status);
            }
            let item = Owned::new(item).ok_or(ERR_SEC_ITEM_NOT_FOUND)?;
            let mut access: *const c_void = std::ptr::null();
            // SAFETY: `item` is a live keychain item; `access` receives an owned
            // `SecAccessRef`.
            let status = unsafe { SecKeychainItemCopyAccess(item.0, &mut access) };
            if status != ERR_SEC_SUCCESS {
                return Err(status);
            }
            let access = Owned::new(access).ok_or(ERR_SEC_PARAM)?;
            // SAFETY: `access` is live; the answer is an owned `CFArrayRef` of
            // `SecACLRef`s (or NULL), and the tag a constant `CFStringRef`.
            let acls = Owned::new(unsafe {
                SecAccessCopyMatchingACLList(access.0, kSecACLAuthorizationDecrypt)
            });
            let mut problems = Vec::new();
            let Some(acls) = acls else {
                return Ok(problems);
            };
            // SAFETY: `acls` is a live `CFArrayRef`; its values are borrowed `SecACLRef`s,
            // alive while it is.
            let count = unsafe { CFArrayGetCount(acls.0) };
            for index in 0..count {
                // SAFETY: `index` is in range; the value is borrowed from `acls`.
                let acl = unsafe { CFArrayGetValueAtIndex(acls.0, index) };
                let mut applications: *const c_void = std::ptr::null();
                let mut description: *const c_void = std::ptr::null();
                let mut prompt: u16 = 0;
                // SAFETY: `acl` is live; the application list (NULL for "any
                // application") and the description come back owned.
                let status = unsafe {
                    SecACLCopyContents(acl, &mut applications, &mut description, &mut prompt)
                };
                let _description = Owned::new(description);
                if status != ERR_SEC_SUCCESS {
                    return Err(status);
                }
                let Some(applications) = Owned::new(applications) else {
                    problems.push("any application may read it".to_owned());
                    continue;
                };
                // SAFETY: A live `CFArrayRef` of `SecTrustedApplicationRef`s.
                let apps = unsafe { CFArrayGetCount(applications.0) };
                for app in 0..apps {
                    // SAFETY: In range, borrowed from `applications`.
                    let application = unsafe { CFArrayGetValueAtIndex(applications.0, app) };
                    let mut data: *const c_void = std::ptr::null();
                    // SAFETY: `application` is live; `data` receives an owned `CFDataRef`.
                    let status = unsafe { SecTrustedApplicationCopyData(application, &mut data) };
                    let Some(data) = Owned::new(data).filter(|_| status == ERR_SEC_SUCCESS) else {
                        continue;
                    };
                    // SAFETY: An owned `CFDataRef`, alive until `data` drops.
                    let bytes = unsafe { data_bytes(data.0) };
                    let path = String::from_utf8_lossy(&bytes)
                        .trim_end_matches('\0')
                        .to_owned();
                    if system_tool(&path) {
                        problems.push(format!("{path} may read it, and any program can run that"));
                    }
                }
            }
            Ok(problems)
        })
    }

    /// The item's secret, `None` if there is no such item. An item of the file keychains
    /// whose access control list lets other programs read it without asking is refused
    /// before its secret is read, so it never causes a prompt (A-14, SEC-0063).
    pub fn read(&self) -> Result<Option<Vec<u8>>, String> {
        for &keychains in self.keychains() {
            if keychains == Keychains::File {
                match self.access_problems() {
                    Ok(problems) if problems.is_empty() => {}
                    Ok(problems) => {
                        return Err(format!(
                            "the Keychain item {:?} is not edom's to use: {}. edom never \
                             makes it so. Delete it in Keychain Access (edom makes a new \
                             one, and the saved cookies are lost) or take those entries off \
                             its Access Control",
                            self.service,
                            problems.join("; ")
                        ))
                    }
                    Err(ERR_SEC_ITEM_NOT_FOUND) => return Ok(None),
                    Err(status) => return Err(status_message(status)),
                }
            }
            match self.copy_data(keychains) {
                Ok(Some(secret)) => return Ok(Some(secret)),
                Ok(None) | Err(ERR_SEC_MISSING_ENTITLEMENT) => {}
                Err(status) => return Err(status_message(status)),
            }
        }
        Ok(None)
    }

    fn add(&self, keychains: Keychains, secret: &[u8], accessible: bool) -> i32 {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: Constants of the framework, as in `query`.
            let mut extra = unsafe {
                vec![
                    (kSecValueData, any(NSData::with_bytes(secret))),
                    (kSecAttrLabel, any(NSString::from_str(&self.service))),
                    (kSecAttrSynchronizable, constant(kCFBooleanFalse)),
                ]
            };
            if accessible {
                // SAFETY: As above.
                extra.push(unsafe {
                    (
                        kSecAttrAccessible,
                        constant(kSecAttrAccessibleWhenUnlockedThisDeviceOnly),
                    )
                });
            }
            let attributes = match self.query(keychains, Use::Add, &extra) {
                Ok(attributes) => attributes,
                Err(status) => return status,
            };
            // SAFETY: `attributes` is a live dictionary; no result is asked for.
            unsafe { SecItemAdd(Retained::as_ptr(&attributes).cast(), std::ptr::null_mut()) }
        })
    }

    /// Store `secret` as a new item: in the data protection keychain if this program may,
    /// else in the login keychain (or the test's file). Never synchronised; only on this
    /// device and while it is unlocked where the keychain takes that. Fails if the item
    /// exists.
    pub fn write(&self, secret: &[u8]) -> Result<(), String> {
        let file = || match self.add(Keychains::File, secret, true) {
            ERR_SEC_PARAM => self.add(Keychains::File, secret, false),
            other => other,
        };
        let status = if self.file.is_some() {
            file()
        } else {
            match self.add(Keychains::DataProtection, secret, true) {
                ERR_SEC_MISSING_ENTITLEMENT => file(),
                other => other,
            }
        };
        match status {
            ERR_SEC_SUCCESS => Ok(()),
            ERR_SEC_DUPLICATE_ITEM => Err("the item exists already".to_owned()),
            other => Err(status_message(other)),
        }
    }

    /// Replace the secret of the item, wherever it is. Never asks: a keychain that would
    /// ask answers with an error instead.
    pub fn update(&self, secret: &[u8]) -> Result<(), String> {
        let mut last = ERR_SEC_ITEM_NOT_FOUND;
        for &keychains in self.keychains() {
            let status = objc2::rc::autoreleasepool(|_| {
                let query = match self.query(keychains, Use::Search, &[]) {
                    Ok(query) => query,
                    Err(status) => return status,
                };
                let data = any(NSData::with_bytes(secret));
                // SAFETY: A constant key of the framework.
                let changes = NSDictionary::from_vec(&[unsafe { key(kSecValueData) }], vec![data]);
                // SAFETY: Both are live dictionaries.
                unsafe {
                    SecItemUpdate(
                        Retained::as_ptr(&query).cast(),
                        Retained::as_ptr(&changes).cast(),
                    )
                }
            });
            match status {
                ERR_SEC_SUCCESS => return Ok(()),
                ERR_SEC_ITEM_NOT_FOUND | ERR_SEC_MISSING_ENTITLEMENT => last = status,
                other => return Err(status_message(other)),
            }
        }
        Err(status_message(last))
    }

    /// Remove the item from both keychains (or the test's file). Returns whether there was
    /// one.
    pub fn delete(&self) -> Result<bool, String> {
        let mut found = false;
        for &keychains in self.keychains() {
            let status =
                objc2::rc::autoreleasepool(|_| match self.query(keychains, Use::Search, &[]) {
                    // SAFETY: `query` is a live dictionary.
                    Ok(query) => unsafe { SecItemDelete(Retained::as_ptr(&query).cast()) },
                    Err(status) => status,
                });
            match status {
                ERR_SEC_SUCCESS => found = true,
                ERR_SEC_ITEM_NOT_FOUND | ERR_SEC_MISSING_ENTITLEMENT => {}
                other => return Err(status_message(other)),
            }
        }
        Ok(found)
    }
}

/// The item's secret is the key, then the state kept with it ([`KeyStore::write_state`]).
/// Builds before SEC-0064 kept the key alone, and read this one as "not a 32-byte key".
fn split_secret(service: &str, mut secret: Vec<u8>, origin: KeyOrigin) -> Result<Obtained, String> {
    let key = secret
        .get(..crate::jar::KEY_LEN)
        .and_then(JarKey::from_bytes)
        .ok_or_else(|| format!("the Keychain item {service:?} does not hold a key"));
    let state = secret
        .get(crate::jar::KEY_LEN..)
        .unwrap_or_default()
        .to_vec();
    secret.zeroize();
    Ok(Obtained {
        key: key?,
        origin,
        state,
    })
}

impl KeyStore for Keychain {
    fn key(&self) -> Result<Obtained, String> {
        if let Some(secret) = self.read()? {
            return split_secret(&self.service, secret, KeyOrigin::Found);
        }
        let key = JarKey::generate()?;
        match self.write(key.bytes()) {
            Ok(()) => Ok(Obtained {
                key,
                origin: KeyOrigin::Made,
                state: Vec::new(),
            }),
            // Made meanwhile by another edom (or another program): use that one, as found.
            Err(_) => {
                let secret = self
                    .read()?
                    .ok_or_else(|| "the Keychain item could not be made".to_owned())?;
                split_secret(&self.service, secret, KeyOrigin::Found)
            }
        }
    }

    fn write_state(&self, key: &JarKey, state: &[u8]) -> Result<(), String> {
        let mut secret = Vec::with_capacity(key.bytes().len() + state.len());
        secret.extend_from_slice(key.bytes());
        secret.extend_from_slice(state);
        let updated = self.update(&secret);
        secret.zeroize();
        updated
    }
}

// ----- PDF views (WV-0054) ----------------------------------------------------------------
//
// PDFKit's classes are reached by name (`AnyClass::get`) and messaged with `msg_send!` with
// the signatures of the SDK's headers (`PDFView.h`, `PDFDocument.h`, `PDFPage.h`,
// `PDFSelection.h`, `PDFAnnotation.h`, `PDFOutline.h`, `PDFDestination.h`, `PDFAction*.h`),
// as the extension classes are (WV-0040): there is no `objc2-pdf-kit` for objc2 0.5. The
// framework is linked for the notification names below, which makes its classes known.

#[link(name = "PDFKit", kind = "framework")]
extern "C" {
    static PDFViewPageChangedNotification: &'static NSString;
    static PDFViewScaleChangedNotification: &'static NSString;
}

/// `NSViewBoundsDidChangeNotification`, AppKit's.
const BOUNDS_CHANGED: &str = "NSViewBoundsDidChangeNotification";
/// `NSViewFrameDidChangeNotification`.
const FRAME_CHANGED: &str = "NSViewFrameDidChangeNotification";
/// What the `identifier` of a PDF view of ours starts with; its id follows.
const PDF_TAG: &str = "edom-pdf-";
/// `kPDFDisplaySinglePage` and `kPDFDisplaySinglePageContinuous`.
const PDF_SINGLE_PAGE: isize = 0;
const PDF_CONTINUOUS: isize = 1;
/// `kPDFDisplayBoxMediaBox`.
const PDF_MEDIA_BOX: isize = 0;
/// How long one [`WebViews::take_events`] may spend reading pages' text, all PDF views
/// together. What is left is read on the next call; the waker is called to get one.
const PDF_TEXT_BUDGET: std::time::Duration = std::time::Duration::from_millis(12);
/// At most this many outline entries are read.
const PDF_OUTLINE_MAX: usize = 5000;

/// What the PDF views' callbacks leave for [`WebViews::take_events`].
#[derive(Default)]
struct PdfShared {
    /// Views that scrolled, zoomed or changed page.
    changed: RefCell<Vec<ViewId>>,
    /// Clicks of the left button on a PDF view: the view, the point in the window,
    /// whether the pointer moved between down and up (a drag), and whether the Command
    /// key was held (SyncTeX's backward search).
    clicks: RefCell<Vec<(ViewId, NSPoint, bool, bool)>>,
    /// Where the left button last went down.
    down: Cell<Option<NSPoint>>,
    /// The directory downloaded PDFs go in; `None`: WebKit shows PDFs itself.
    dir: RefCell<Option<PathBuf>>,
    next_download: Cell<u64>,
    /// Downloads in progress, with their delegates (a download's delegate is weak).
    downloads: RefCell<Vec<(Retained<WKDownload>, Retained<PdfDownload>)>>,
    /// Downloads that ended, to drop in [`WebViews::take_events`].
    ended: RefCell<Vec<usize>>,
}

struct PdfDelegateIvars {
    view: ViewId,
    shared: Rc<Shared>,
}

declare_class!(
    /// The delegate of one PDF view, and the observer of its scrolling.
    struct PdfDelegate;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`), where PDFKit calls delegates and the notification
    // center delivers the view's notifications; it does not implement `Drop`.
    unsafe impl ClassType for PdfDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomPdfViewDelegate";
    }

    impl DeclaredClass for PdfDelegate {
        type Ivars = PdfDelegateIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for PdfDelegate {}

    // SAFETY: `PDFViewWillClickOnLink:withURL:` is `PDFViewDelegate`'s (`PDFView.h`): the
    // view and an `NSURL`. `changed:` is the selector given to the notification center,
    // which passes the notification.
    unsafe impl PdfDelegate {
        #[method(PDFViewWillClickOnLink:withURL:)]
        fn will_click_link(&self, _sender: &AnyObject, url: &NSURL) {
            // A link out of the document is the editor's to follow (P-07); PDFView would
            // open it with the system's browser. Links inside it the view follows itself.
            let url = url_string(url).unwrap_or_default();
            self.ivars().shared.push(Event::Pdf {
                view: self.ivars().view,
                event: crate::PdfViewEvent::Link { url },
            });
        }

        #[method(changed:)]
        fn changed(&self, _notification: &NSNotification) {
            let shared = &self.ivars().shared;
            let view = self.ivars().view;
            let first = {
                let mut changed = shared.pdf.changed.borrow_mut();
                let first = !changed.contains(&view);
                if first {
                    changed.push(view);
                }
                first
            };
            if first {
                (shared.wake)();
            }
        }
    }
);

impl PdfDelegate {
    fn new(mtm: MainThreadMarker, view: ViewId, shared: Rc<Shared>) -> Retained<PdfDelegate> {
        let this = mtm
            .alloc::<PdfDelegate>()
            .set_ivars(PdfDelegateIvars { view, shared });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }
}

struct PdfDownloadIvars {
    view: ViewId,
    url: String,
    shared: Rc<Shared>,
    path: RefCell<Option<PathBuf>>,
    /// The response was not a PDF, and its download was cancelled.
    not_pdf: RefCell<bool>,
}

declare_class!(
    /// The delegate of the download of a page's PDF for edom's own view (`web-pdf-open`).
    struct PdfDownload;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`), where WebKit calls download delegates; it does not
    // implement `Drop`.
    unsafe impl ClassType for PdfDownload {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomPdfDownload";
    }

    impl DeclaredClass for PdfDownload {
        type Ivars = PdfDownloadIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for PdfDownload {}

    // SAFETY: The method signatures are the protocol's, as `objc2-web-kit` declares them.
    unsafe impl WKDownloadDelegate for PdfDownload {
        #[method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:)]
        fn decide_destination(
            &self,
            _download: &WKDownload,
            response: &objc2_foundation::NSURLResponse,
            suggested: &NSString,
            handler: &block2::Block<dyn Fn(*mut NSURL)>,
        ) {
            let shared = &self.ivars().shared.pdf;
            let dir = shared.dir.borrow().clone();
            let Some(dir) = dir else {
                handler.call((std::ptr::null_mut(),));
                return;
            };
            // What the owner asked edom's view to open must be a PDF; anything else is
            // not parsed (spec/web/browser-security.md#R22).
            // SAFETY: Property reads of a live URL response.
            let (mime, url) = unsafe {
                (
                    response.MIMEType().map(|m| m.to_string()),
                    response.URL().and_then(|u| url_string(&u)).unwrap_or_default(),
                )
            };
            if !crate::pdf::is_pdf_response(mime.as_deref(), &url) {
                *self.ivars().not_pdf.borrow_mut() = true;
                handler.call((std::ptr::null_mut(),));
                return;
            }
            let n = shared.next_download.get();
            shared.next_download.set(n + 1);
            let name = crate::pdf::download_name(&suggested.to_string());
            let path = dir.join(format!("{n}-{name}"));
            // WebKit refuses a destination that exists.
            let _ = std::fs::remove_file(&path);
            // SAFETY: A generated binding with a live string.
            let url = unsafe { NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())) };
            *self.ivars().path.borrow_mut() = Some(path);
            handler.call((Retained::as_ptr(&url).cast_mut(),));
        }

        #[method(downloadDidFinish:)]
        fn did_finish(&self, download: &WKDownload) {
            let ivars = self.ivars();
            let path = ivars.path.borrow_mut().take();
            if let Some(path) = path {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                // It may be kept (`web-save-next-pdf`): from the internet (SEC-0087). One
                // that cannot be quarantined is not handed on (fail closed, R155).
                match quarantine(&path) {
                    Ok(()) => ivars.shared.push(Event::PdfDownloaded {
                        view: ivars.view,
                        url: ivars.url.clone(),
                        path,
                    }),
                    Err(why) => {
                        let _ = std::fs::remove_file(&path);
                        ivars.shared.push(Event::PdfDownloadFailed {
                            view: ivars.view,
                            url: ivars.url.clone(),
                            message: format!("it could not be quarantined: {why}"),
                        });
                    }
                }
            }
            self.ended(download);
        }

        #[method(download:didFailWithError:resumeData:)]
        fn did_fail(&self, download: &WKDownload, error: &NSError, _resume: Option<&NSData>) {
            let ivars = self.ivars();
            if let Some(path) = ivars.path.borrow_mut().take() {
                let _ = std::fs::remove_file(path);
            }
            let message = if *ivars.not_pdf.borrow() {
                "it is not a PDF".to_owned()
            } else {
                error_text(error)
            };
            ivars.shared.push(Event::PdfDownloadFailed {
                view: ivars.view,
                url: ivars.url.clone(),
                message,
            });
            self.ended(download);
        }
    }
);

impl PdfDownload {
    fn new(mtm: MainThreadMarker, view: ViewId, url: String, shared: Rc<Shared>) -> Retained<Self> {
        let this = mtm.alloc::<PdfDownload>().set_ivars(PdfDownloadIvars {
            view,
            url,
            shared,
            path: RefCell::default(),
            not_pdf: RefCell::default(),
        });
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }

    /// The download is over: it is let go of in [`WebViews::take_events`], not here,
    /// inside its own delegate's call.
    fn ended(&self, download: &WKDownload) {
        let pdf = &self.ivars().shared.pdf;
        let index = pdf
            .downloads
            .borrow()
            .iter()
            .position(|(d, _)| std::ptr::eq(&**d, download));
        if let Some(index) = index {
            pdf.ended.borrow_mut().push(index);
        }
    }
}

/// The page and height at the top and at the bottom of a PDF view, and its zoom.
type Viewport = ((usize, f32), (usize, f32), u32);

/// One page's characters as PDFKit counts them: the UTF-16 offset of each character.
struct PdfPageMap {
    utf16: Vec<u32>,
}

struct PdfView {
    /// The view's superview, as a web view has (WV-0023).
    clip: Retained<ClipView>,
    view: Retained<AnyObject>,
    document: Retained<AnyObject>,
    delegate: Retained<PdfDelegate>,
    /// The pages read so far, in order.
    pages: Vec<PdfPageMap>,
    page_count: usize,
    /// What the last [`PdfViewEvent::Viewport`] said.
    last_viewport: Option<Viewport>,
    /// The page being read, when a budget ran out within it (SEC-0099).
    partial: Option<PdfPartial>,
}

/// A page whose characters' boxes are being found, a budget at a time: a page of a million
/// characters does not hold up input while it is read.
struct PdfPartial {
    index: usize,
    page: Retained<AnyObject>,
    text: String,
    chars: Vec<char>,
    utf16: Vec<u32>,
    boxes: Vec<[f32; 4]>,
}

/// A page's text is read up to this many characters; the rest is left out.
const PDF_PAGE_CHARS_MAX: usize = 1 << 20;

fn ns_string(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

/// An `NSColor` of `rgb` (0xRRGGBB) with `alpha`.
fn ns_colour(rgb: u32, alpha: f64) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get("NSColor")?;
    let part = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.0;
    // SAFETY: `colorWithSRGBRed:green:blue:alpha:` (NSColor.h) takes four CGFloats and
    // returns an autoreleased colour.
    unsafe {
        msg_send_id![class, colorWithSRGBRed: part(16), green: part(8), blue: part(0), alpha: alpha]
    }
}

/// The page `view` shows at (`x`, `y`) of the view's own coordinates, and the point on it.
fn pdf_page_at(view: &AnyObject, document: &AnyObject, point: NSPoint) -> Option<(usize, NSPoint)> {
    // SAFETY: `pageForPoint:nearest:` and `convertPoint:toPage:` (PDFView.h) take a point
    // in the view's coordinates, a BOOL and a page; `indexForPage:` (PDFDocument.h)
    // returns an NSUInteger.
    unsafe {
        let page: Option<Retained<AnyObject>> =
            msg_send_id![view, pageForPoint: point, nearest: Bool::YES];
        let page = page?;
        let on_page: NSPoint = msg_send![view, convertPoint: point, toPage: &*page];
        let index: usize = msg_send![document, indexForPage: &*page];
        Some((index, on_page))
    }
}

/// Where a destination goes: its page and height.
fn pdf_destination(document: &AnyObject, destination: &AnyObject) -> Option<(usize, Option<f32>)> {
    // SAFETY: `page` and `point` are PDFDestination's properties (a PDFPage, an NSPoint);
    // `indexForPage:` as above.
    unsafe {
        let page: Option<Retained<AnyObject>> = msg_send_id![destination, page];
        let page = page?;
        let index: usize = msg_send![document, indexForPage: &*page];
        let point: NSPoint = msg_send![destination, point];
        // `kPDFDestinationUnspecifiedValue` is FLT_MAX.
        #[allow(clippy::cast_possible_truncation)]
        let y = (point.y.abs() < 1e30).then_some(point.y as f32);
        Some((index, y))
    }
}

/// Whether `object` answers `selector`.
fn responds(object: &AnyObject, selector: objc2::runtime::Sel) -> bool {
    // SAFETY: `respondsToSelector:` is valid for any object and returns a BOOL.
    let yes: bool = unsafe { msg_send![object, respondsToSelector: selector] };
    yes
}

/// The links of `page`.
fn pdf_links(document: &AnyObject, page: &AnyObject) -> Vec<crate::PdfLinkInfo> {
    let mut links = Vec::new();
    // SAFETY: `annotations` (PDFPage.h) is an array of PDFAnnotation; `type`, `bounds`,
    // `URL`, `destination` and `action` are PDFAnnotation's properties; an action is a
    // PDFActionURL (`URL`) or a PDFActionGoTo (`destination`), told apart by asking.
    unsafe {
        let annotations: Option<Retained<NSArray<AnyObject>>> = msg_send_id![page, annotations];
        let Some(annotations) = annotations else {
            return links;
        };
        for annotation in annotations.iter() {
            let kind: Option<Retained<NSString>> = msg_send_id![annotation, type];
            if !kind.is_some_and(|kind| kind.to_string().trim_start_matches('/') == "Link") {
                continue;
            }
            let rect: NSRect = msg_send![annotation, bounds];
            #[allow(clippy::cast_possible_truncation)]
            let rect = [
                rect.origin.x as f32,
                rect.origin.y as f32,
                rect.size.width as f32,
                rect.size.height as f32,
            ];
            let mut target = None;
            let url: Option<Retained<NSURL>> = msg_send_id![annotation, URL];
            if let Some(url) = url.and_then(|url| url_string(&url)) {
                target = Some(crate::PdfTarget::Url(url));
            }
            if target.is_none() {
                let destination: Option<Retained<AnyObject>> =
                    msg_send_id![annotation, destination];
                if let Some((page, y)) = destination.and_then(|d| pdf_destination(document, &d)) {
                    target = Some(crate::PdfTarget::Page { page, y });
                }
            }
            if target.is_none() {
                let action: Option<Retained<AnyObject>> = msg_send_id![annotation, action];
                if let Some(action) = action {
                    if responds(&action, objc2::sel!(URL)) {
                        let url: Option<Retained<NSURL>> = msg_send_id![&*action, URL];
                        target = url
                            .and_then(|url| url_string(&url))
                            .map(crate::PdfTarget::Url);
                    } else if responds(&action, objc2::sel!(destination)) {
                        let destination: Option<Retained<AnyObject>> =
                            msg_send_id![&*action, destination];
                        target = destination
                            .and_then(|d| pdf_destination(document, &d))
                            .map(|(page, y)| crate::PdfTarget::Page { page, y });
                    }
                }
            }
            if let Some(target) = target {
                links.push(crate::PdfLinkInfo { rect, target });
            }
        }
    }
    links
}

/// The document at `path`: a PDF when its name ends in `.pdf`, as every download's does,
/// and otherwise an image, made the one page of a new document (WV-0077). So bytes from a
/// web page never reach the image decoders here.
fn pdf_document(
    document_class: &'static AnyClass,
    path: &Path,
) -> Result<Retained<AnyObject>, &'static str> {
    let is_pdf = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    let file = ns_string(&path.to_string_lossy());
    if !is_pdf {
        let not_image = "the file is not an image macOS can read";
        let page_class = AnyClass::get("PDFPage").ok_or("PDFKit is not there")?;
        // SAFETY: `initWithContentsOfFile:` (NSImage.h) takes a path and returns nil for a
        // file that is no image; `initWithImage:` (PDFPage.h) takes an NSImage and may
        // return nil; `init` and `insertPage:atIndex:` (PDFDocument.h) make a document and
        // give it the page, which it retains. Each `alloc` is the class's.
        return unsafe {
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![NSImage::class(), alloc];
            let image: Option<Retained<AnyObject>> =
                msg_send_id![allocated, initWithContentsOfFile: &*file];
            let image = image.ok_or(not_image)?;
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![page_class, alloc];
            let page: Option<Retained<AnyObject>> = msg_send_id![allocated, initWithImage: &*image];
            let page = page.ok_or(not_image)?;
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![document_class, alloc];
            let document: Option<Retained<AnyObject>> = msg_send_id![allocated, init];
            let document = document.ok_or("PDFKit is not there")?;
            let _: () = msg_send![&*document, insertPage: &*page, atIndex: 0usize];
            Ok(document)
        };
    }
    // SAFETY: A generated binding with a live string.
    let url = unsafe { NSURL::fileURLWithPath(&file) };
    // SAFETY: `initWithURL:` (PDFDocument.h) takes a file URL and returns nil for a
    // file that is no PDF; `alloc` is the class's.
    let document: Option<Retained<AnyObject>> = unsafe {
        let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![document_class, alloc];
        msg_send_id![allocated, initWithURL: &*url]
    };
    let document = document.ok_or("the file is not a PDF PDFKit can read")?;
    // SAFETY: `isLocked` (PDFDocument.h) returns a BOOL.
    let locked: bool = unsafe { msg_send![&*document, isLocked] };
    if locked {
        return Err("the PDF is locked with a password");
    }
    Ok(document)
}

/// The outline of `document`, depth first.
fn pdf_outline(document: &AnyObject) -> Vec<crate::PdfOutlineEntry> {
    let mut entries = Vec::new();
    // SAFETY: `outlineRoot` (PDFDocument.h) is a PDFOutline or nil; `numberOfChildren`
    // (NSUInteger), `childAtIndex:`, `label` and `destination` are PDFOutline's.
    unsafe {
        let root: Option<Retained<AnyObject>> = msg_send_id![document, outlineRoot];
        let Some(root) = root else {
            return entries;
        };
        let mut stack: Vec<(Retained<AnyObject>, usize, usize)> = vec![(root, 0, 0)];
        while let Some((node, depth, next)) = stack.pop() {
            let children: usize = msg_send![&*node, numberOfChildren];
            if next >= children || entries.len() >= PDF_OUTLINE_MAX {
                continue;
            }
            let child: Option<Retained<AnyObject>> = msg_send_id![&*node, childAtIndex: next];
            stack.push((node, depth, next + 1));
            let Some(child) = child else {
                continue;
            };
            let label: Option<Retained<NSString>> = msg_send_id![&*child, label];
            let mut destination: Option<Retained<AnyObject>> = msg_send_id![&*child, destination];
            if destination.is_none() {
                let action: Option<Retained<AnyObject>> = msg_send_id![&*child, action];
                if let Some(action) = action.filter(|a| responds(a, objc2::sel!(destination))) {
                    destination = msg_send_id![&*action, destination];
                }
            }
            if let (Some(label), Some((page, y))) = (
                label,
                destination.and_then(|d| pdf_destination(document, &d)),
            ) {
                entries.push(crate::PdfOutlineEntry {
                    title: label.to_string(),
                    depth,
                    page,
                    y,
                });
            }
            stack.push((child, depth + 1, 0));
        }
    }
    entries
}

/// Which PDF view of ours `view` is, or is inside of.
fn pdf_view_tag(view: &NSView) -> Option<ViewId> {
    let mut view = view.retain();
    loop {
        // SAFETY: `identifier` is an NSUserInterfaceItemIdentification property every
        // NSView has; it returns an NSString or nil.
        let identifier: Option<Retained<NSString>> = unsafe { msg_send_id![&*view, identifier] };
        if let Some(id) =
            identifier.and_then(|id| id.to_string().strip_prefix(PDF_TAG)?.parse().ok())
        {
            return Some(id);
        }
        // SAFETY: A property read of a live view.
        view = unsafe { view.superview() }?;
    }
}

impl WebViews {
    /// Put the PDFs fetched for edom's own PDF view ([`WebViews::open_pdf`]) in `dir` (a
    /// private directory of the host's); with `None`, there is no PDF view for pages'
    /// PDFs. A PDF a page goes to is always shown by WebKit itself
    /// (spec/web/browser-security.md#R22).
    pub fn set_pdf_downloads(&mut self, dir: Option<PathBuf>) {
        *self.shared.pdf.dir.borrow_mut() = dir;
    }

    /// Fetch `url` with `view`'s data store (its cookies) for edom's own PDF view, because
    /// the owner asked (`web-pdf-open`): reported as [`Event::PdfDownloaded`], or as
    /// [`Event::PdfDownloadFailed`] when it is not a PDF or cannot be fetched. The view
    /// stays on what it shows.
    pub fn open_pdf(&mut self, view: ViewId, url: &str) {
        let fail = |shared: &Shared, message: &str| {
            shared.push(Event::PdfDownloadFailed {
                view,
                url: url.to_owned(),
                message: message.to_owned(),
            });
        };
        if self.shared.pdf.dir.borrow().is_none() {
            fail(&self.shared, "there is no PDF view in this run");
            return;
        }
        let Some(found) = self.views.get(&view) else {
            fail(&self.shared, "the page has no view");
            return;
        };
        // SAFETY: A generated constructor with a live string.
        let Some(ns_url) = (unsafe { NSURL::URLWithString(&NSString::from_str(url)) }) else {
            fail(&self.shared, "its address is not one WebKit reads");
            return;
        };
        let shared = self.shared.clone();
        let owned = url.to_owned();
        let block = RcBlock::new(move |download: NonNull<WKDownload>| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            // SAFETY: WebKit passes a live download for the duration of the call.
            let download = unsafe { download.as_ref() };
            let delegate = PdfDownload::new(mtm, view, owned.clone(), shared.clone());
            // SAFETY: Generated binding; the download's delegate is weak and is kept in
            // `downloads` until the download ends.
            unsafe { download.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
            shared
                .pdf
                .downloads
                .borrow_mut()
                .push((download.retain(), delegate));
        });
        // SAFETY: Generated bindings with live arguments, on the main thread. WebKit copies
        // the block.
        unsafe {
            let request = NSURLRequest::requestWithURL(&ns_url);
            found
                .web_view
                .startDownloadUsingRequest_completionHandler(&request, &block);
        }
    }

    /// Make PDF view `view` for the PDF file at `path`, hidden. Answers with
    /// [`PdfViewEvent::Opened`] and then the pages' text, or [`PdfViewEvent::Failed`].
    pub fn pdf_open(&mut self, view: ViewId, path: &Path) {
        if self.pdfs.contains_key(&view) {
            return;
        }
        let fail = |shared: &Shared, message: String| {
            shared.push(Event::Pdf {
                view,
                event: crate::PdfViewEvent::Failed { message },
            });
        };
        let (Some(view_class), Some(document_class)) =
            (AnyClass::get("PDFView"), AnyClass::get("PDFDocument"))
        else {
            fail(&self.shared, "PDFKit is not there".to_owned());
            return;
        };
        let mtm = self.mtm;
        let document = match pdf_document(document_class, path) {
            Ok(document) => document,
            Err(message) => {
                fail(&self.shared, message.to_owned());
                return;
            }
        };
        let delegate = PdfDelegate::new(mtm, view, self.shared.clone());
        // SAFETY: Generated bindings and PDFView's methods (PDFView.h) on live objects on
        // the main thread: `initWithFrame:` is NSView's designated initialiser; the
        // document, the delegate (held by `PdfView`, the view's reference is weak), BOOLs,
        // an NSInteger display mode. The notification center is given `delegate`, removed
        // again in `pdf_close` before it goes.
        let (clip, pdf_view) = unsafe {
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![view_class, alloc];
            let pdf_view: Retained<AnyObject> = msg_send_id![allocated, initWithFrame: frame];
            let _: () = msg_send![&*pdf_view, setDocument: &*document];
            let _: () = msg_send![&*pdf_view, setAutoScales: true];
            let _: () = msg_send![&*pdf_view, setDisplayMode: PDF_CONTINUOUS];
            let _: () = msg_send![&*pdf_view, setDelegate: &*delegate];
            let _: () =
                msg_send![&*pdf_view, setIdentifier: &*ns_string(&format!("{PDF_TAG}{view}"))];
            let clip = ClipView::new(mtm, frame);
            clip.setWantsLayer(true);
            let can_clip: bool =
                msg_send![&clip, respondsToSelector: objc2::sel!(setClipsToBounds:)];
            if can_clip {
                let _: () = msg_send![&clip, setClipsToBounds: true];
            }
            clip.setHidden(true);
            let as_view: &NSView = &*(Retained::as_ptr(&pdf_view).cast::<NSView>());
            clip.addSubview(as_view);
            self.host.addSubview(&clip);
            let center: Option<Retained<AnyObject>> = AnyClass::get("NSNotificationCenter")
                .and_then(|class| msg_send_id![class, defaultCenter]);
            if let Some(center) = center {
                for name in [
                    PDFViewPageChangedNotification,
                    PDFViewScaleChangedNotification,
                ] {
                    let _: () = msg_send![&*center, addObserver: &*delegate, selector: objc2::sel!(changed:), name: name, object: &*pdf_view];
                }
                let document_view: Option<Retained<NSView>> =
                    msg_send_id![&*pdf_view, documentView];
                let content: Option<Retained<NSView>> = document_view.and_then(|d| d.superview());
                for observed in [content, Some(as_view.retain())].into_iter().flatten() {
                    observed.setPostsBoundsChangedNotifications(true);
                    observed.setPostsFrameChangedNotifications(true);
                    for name in [BOUNDS_CHANGED, FRAME_CHANGED] {
                        let _: () = msg_send![&*center, addObserver: &*delegate, selector: objc2::sel!(changed:), name: &*ns_string(name), object: &*observed];
                    }
                }
            }
            (clip, pdf_view)
        };
        // SAFETY: `pageCount` (PDFDocument.h) returns an NSUInteger; `documentAttributes`
        // a dictionary or nil, whose `Title` (PDFDocumentTitleAttribute) is a string.
        let (page_count, title) = unsafe {
            let count: usize = msg_send![&*document, pageCount];
            let attributes: Option<Retained<NSDictionary<NSString, AnyObject>>> =
                msg_send_id![&*document, documentAttributes];
            let title = attributes.and_then(|attributes| {
                let value: Option<Retained<AnyObject>> =
                    msg_send_id![&*attributes, objectForKey: &*ns_string("Title")];
                let value = value?;
                let is_string: bool = msg_send![&*value, isKindOfClass: NSString::class()];
                is_string.then(|| (*(Retained::as_ptr(&value).cast::<NSString>())).to_string())
            });
            (count, title)
        };
        let outline = pdf_outline(&document);
        self.install_pdf_monitor();
        self.pdfs.insert(
            view,
            PdfView {
                clip,
                view: pdf_view,
                document,
                delegate,
                pages: Vec::new(),
                page_count,
                last_viewport: None,
                partial: None,
            },
        );
        self.shared.push(Event::Pdf {
            view,
            event: crate::PdfViewEvent::Opened {
                pages: page_count,
                outline,
                title,
            },
        });
    }

    /// Show the PDF file at `path`, rewritten, in PDF view `view` in place of the document
    /// it shows: in the same display mode and zoom, scrolled to the same place, in one turn
    /// of the run loop so that nothing is drawn between (spec/web/pdf.md#R122). Answers with
    /// [`PdfViewEvent::Opened`] and the pages' text again, as an open does; or, when the
    /// file cannot be read, with [`PdfViewEvent::Failed`], the old document still shown.
    pub fn pdf_reload(&mut self, view: ViewId, path: &Path) {
        let fail = |shared: &Shared, message: &str| {
            shared.push(Event::Pdf {
                view,
                event: crate::PdfViewEvent::Failed {
                    message: message.to_owned(),
                },
            });
        };
        if !self.pdfs.contains_key(&view) {
            // No view (it never opened): open it as the first time.
            self.pdf_open(view, path);
            return;
        }
        let Some(document_class) = AnyClass::get("PDFDocument") else {
            fail(&self.shared, "PDFKit is not there");
            return;
        };
        let document = match pdf_document(document_class, path) {
            Ok(document) => document,
            Err(message) => {
                fail(&self.shared, message);
                return;
            }
        };
        let Some(found) = self.pdfs.get_mut(&view) else {
            return;
        };
        // SAFETY: PDFView's properties and methods (PDFView.h) on the live view on the main
        // thread: `displayMode` (an NSInteger), `autoScales` (a BOOL), `scaleFactor` (a
        // CGFloat) and their setters, `setHighlightedSelections:` with nil,
        // `setDocument:`, `layoutDocumentView`; NSView's `superview`, `bounds`, `frame`;
        // NSClipView's `scrollToPoint:` and NSScrollView's `reflectScrolledClipView:`.
        unsafe {
            let mode: isize = msg_send![&*found.view, displayMode];
            let auto: bool = msg_send![&*found.view, autoScales];
            let scale: f64 = msg_send![&*found.view, scaleFactor];
            let document_view: Option<Retained<NSView>> = msg_send_id![&*found.view, documentView];
            let origin = document_view
                .as_ref()
                .and_then(|d| d.superview())
                .map(|clip| clip.bounds().origin);
            let none: *const AnyObject = std::ptr::null();
            let _: () = msg_send![&*found.view, setHighlightedSelections: none];
            let _: () = msg_send![&*found.view, setDocument: &*document];
            let _: () = msg_send![&*found.view, setDisplayMode: mode];
            if auto {
                let _: () = msg_send![&*found.view, setAutoScales: true];
            } else {
                let _: () = msg_send![&*found.view, setAutoScales: false];
                let _: () = msg_send![&*found.view, setScaleFactor: scale];
            }
            let _: () = msg_send![&*found.view, layoutDocumentView];
            let document_view: Option<Retained<NSView>> = msg_send_id![&*found.view, documentView];
            if let (Some(origin), Some(document_view)) = (origin, document_view) {
                if let Some(clip) = document_view.superview() {
                    let visible = clip.bounds();
                    let height = document_view.frame().size.height;
                    let y = origin.y.clamp(0.0, (height - visible.size.height).max(0.0));
                    let _: () = msg_send![&*clip, scrollToPoint: NSPoint::new(origin.x, y)];
                    if let Some(scroll) = clip.superview() {
                        let _: () = msg_send![&*scroll, reflectScrolledClipView: &*clip];
                    }
                }
            }
        }
        // SAFETY: as in `pdf_open`: `pageCount`, `documentAttributes` and its `Title`.
        let (page_count, title) = unsafe {
            let count: usize = msg_send![&*document, pageCount];
            let attributes: Option<Retained<NSDictionary<NSString, AnyObject>>> =
                msg_send_id![&*document, documentAttributes];
            let title = attributes.and_then(|attributes| {
                let value: Option<Retained<AnyObject>> =
                    msg_send_id![&*attributes, objectForKey: &*ns_string("Title")];
                let value = value?;
                let is_string: bool = msg_send![&*value, isKindOfClass: NSString::class()];
                is_string.then(|| (*(Retained::as_ptr(&value).cast::<NSString>())).to_string())
            });
            (count, title)
        };
        let outline = pdf_outline(&document);
        found.document = document;
        found.pages = Vec::new();
        found.page_count = page_count;
        found.partial = None;
        found.last_viewport = None;
        self.shared.push(Event::Pdf {
            view,
            event: crate::PdfViewEvent::Opened {
                pages: page_count,
                outline,
                title,
            },
        });
        self.pdf_report_viewport(view, true);
    }

    /// Destroy PDF view `view`.
    pub fn pdf_close(&mut self, view: ViewId) {
        let Some(removed) = self.pdfs.remove(&view) else {
            return;
        };
        // SAFETY: The observer is removed from the notification center before it can go;
        // the delegate is unset; NSView's `removeFromSuperview` on live views.
        unsafe {
            let center: Option<Retained<AnyObject>> = AnyClass::get("NSNotificationCenter")
                .and_then(|class| msg_send_id![class, defaultCenter]);
            if let Some(center) = center {
                let _: () = msg_send![&*center, removeObserver: &*removed.delegate];
            }
            let none: *const AnyObject = std::ptr::null();
            let _: () = msg_send![&*removed.view, setDelegate: none];
            let _: () = msg_send![&*removed.view, removeFromSuperview];
            removed.clip.removeFromSuperview();
        }
        self.shared.pdf.changed.borrow_mut().retain(|v| *v != view);
    }

    pub fn contains_pdf(&self, view: ViewId) -> bool {
        self.pdfs.contains_key(&view)
    }

    /// Read pages' text for the PDF views that have pages left, within the time budget,
    /// and report what the views that changed show.
    fn pdf_take_events(&mut self) {
        let ended: Vec<usize> = std::mem::take(&mut *self.shared.pdf.ended.borrow_mut());
        if !ended.is_empty() {
            let mut downloads = self.shared.pdf.downloads.borrow_mut();
            let mut ended = ended;
            ended.sort_unstable();
            ended.dedup();
            for index in ended.into_iter().rev() {
                if index < downloads.len() {
                    downloads.remove(index);
                }
            }
        }
        let clicks: Vec<(ViewId, NSPoint, bool, bool)> =
            std::mem::take(&mut *self.shared.pdf.clicks.borrow_mut());
        for (view, point, dragged, command) in clicks {
            self.pdf_click(view, point, dragged, command);
        }
        let changed: Vec<ViewId> = std::mem::take(&mut *self.shared.pdf.changed.borrow_mut());
        for view in changed {
            self.pdf_report_viewport(view, false);
        }
        let start = std::time::Instant::now();
        let mut more = false;
        let ids: Vec<ViewId> = self.pdfs.keys().copied().collect();
        for view in ids {
            while let Some(found) = self.pdfs.get_mut(&view) {
                if found.pages.len() >= found.page_count {
                    break;
                }
                if start.elapsed() > PDF_TEXT_BUDGET {
                    more = true;
                    break;
                }
                let index = found.pages.len();
                // What PDFKit makes for a page is let go page by page, not when the run
                // loop next drains (SEC-0099).
                let read = objc2::rc::autoreleasepool(|_| {
                    pdf_read_page(found, index, start + PDF_TEXT_BUDGET)
                });
                let (event, map) = match read {
                    PdfRead::Done(read) => read,
                    PdfRead::More => {
                        more = true;
                        break;
                    }
                    PdfRead::NoPage => (
                        crate::PdfViewEvent::Page {
                            index,
                            text: String::new(),
                            boxes: Vec::new(),
                            size: [0.0, 0.0],
                            links: Vec::new(),
                        },
                        PdfPageMap { utf16: vec![0] },
                    ),
                };
                found.pages.push(map);
                self.shared
                    .events
                    .borrow_mut()
                    .push(Event::Pdf { view, event });
            }
        }
        if more {
            (self.shared.wake)();
        }
    }

    /// Report what PDF view `view` shows, if it changed (or always, with `force`).
    fn pdf_report_viewport(&mut self, view: ViewId, force: bool) {
        let Some(found) = self.pdfs.get_mut(&view) else {
            return;
        };
        // SAFETY: Property reads of a live view (NSView's `bounds`, `isFlipped`;
        // PDFView's `scaleFactor`, a CGFloat).
        let (bounds, flipped, scale) = unsafe {
            let bounds: NSRect = msg_send![&*found.view, bounds];
            let flipped: bool = msg_send![&*found.view, isFlipped];
            let scale: f64 = msg_send![&*found.view, scaleFactor];
            (bounds, flipped, scale)
        };
        let x = bounds.origin.x + bounds.size.width / 2.0;
        let (top_y, bottom_y) = if flipped {
            (
                bounds.origin.y + 1.0,
                bounds.origin.y + bounds.size.height - 1.0,
            )
        } else {
            (
                bounds.origin.y + bounds.size.height - 1.0,
                bounds.origin.y + 1.0,
            )
        };
        let top = pdf_page_at(&found.view, &found.document, NSPoint::new(x, top_y));
        let bottom = pdf_page_at(&found.view, &found.document, NSPoint::new(x, bottom_y));
        let (Some(top), Some(bottom)) = (top, bottom) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let now = (
            (top.0, top.1.y as f32),
            (bottom.0, bottom.1.y as f32),
            (scale * 100.0).round() as u32,
        );
        if !force && found.last_viewport == Some(now) {
            return;
        }
        found.last_viewport = Some(now);
        self.shared.events.borrow_mut().push(Event::Pdf {
            view,
            event: crate::PdfViewEvent::Viewport {
                top: now.0,
                bottom: now.1,
                scale: now.2,
            },
        });
    }

    fn pdf_click(&mut self, view: ViewId, point: NSPoint, dragged: bool, command: bool) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // SAFETY: NSView's `convertPoint:fromView:` with nil for the window; PDFView's
        // `currentSelection` (a PDFSelection or nil) and `setCurrentSelection:`; the
        // selection's `pages` (an array of PDFPage), `rangeAtIndex:onPage:` (an NSRange
        // in the page's UTF-16 text) and `numberOfTextRangesOnPage:`.
        unsafe {
            let none: *const AnyObject = std::ptr::null();
            let in_view: NSPoint = msg_send![&*found.view, convertPoint: point, fromView: none];
            let selection: Option<Retained<AnyObject>> =
                msg_send_id![&*found.view, currentSelection];
            let text: Option<Retained<NSString>> =
                selection.as_ref().and_then(|s| msg_send_id![&**s, string]);
            let selected = dragged && text.is_some_and(|t| !t.to_string().trim().is_empty());
            if selected {
                let selection = selection.expect("has text");
                let pages: Option<Retained<NSArray<AnyObject>>> = msg_send_id![&*selection, pages];
                let pages = pages.map(|p| p.to_vec_retained()).unwrap_or_default();
                let place = |page: &AnyObject, last: bool| -> Option<(usize, usize)> {
                    let index: usize = msg_send![&*found.document, indexForPage: page];
                    let ranges: usize = msg_send![&*selection, numberOfTextRangesOnPage: page];
                    if ranges == 0 {
                        return None;
                    }
                    let range: objc2_foundation::NSRange = msg_send![&*selection, rangeAtIndex: if last { ranges - 1 } else { 0 }, onPage: page];
                    let map = found.pages.get(index)?;
                    let unit = if last {
                        (range.location + range.length).saturating_sub(1)
                    } else {
                        range.location
                    };
                    let char_index = map
                        .utf16
                        .partition_point(|u| (*u as usize) <= unit)
                        .saturating_sub(1);
                    Some((index, char_index))
                };
                let start = pages.first().and_then(|p| place(p, false));
                let end = pages.last().and_then(|p| place(p, true));
                let _: () = msg_send![&*found.view, setCurrentSelection: none];
                if let (Some(start), Some(end)) = (start, end) {
                    self.shared.events.borrow_mut().push(Event::Pdf {
                        view,
                        event: crate::PdfViewEvent::Selected { start, end },
                    });
                }
                return;
            }
            if let Some((page, at)) = pdf_page_at(&found.view, &found.document, in_view) {
                #[allow(clippy::cast_possible_truncation)]
                let (x, y) = (at.x as f32, at.y as f32);
                let event = if command {
                    crate::PdfViewEvent::CommandClick { page, x, y }
                } else {
                    crate::PdfViewEvent::Click { page, x, y }
                };
                self.shared
                    .events
                    .borrow_mut()
                    .push(Event::Pdf { view, event });
            }
        }
    }

    /// Watch the left button over PDF views, for [`PdfViewEvent::Click`] and
    /// [`PdfViewEvent::Selected`]. The event goes on to the view as before.
    fn install_pdf_monitor(&mut self) {
        if self.pdf_monitor.is_some() {
            return;
        }
        let shared = self.shared.clone();
        let hosts = self.hosts.clone();
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a live event for the duration of the call; the mask
            // selects left-mouse events, for which these are valid property reads.
            // `hitTest:` takes a point in the superview's coordinates (the content
            // view's frame's, the window's for the content view).
            unsafe {
                let e = event.as_ref();
                let Some((_, host)) = host_of_event(&hosts, e.windowNumber()) else {
                    return event.as_ptr();
                };
                let point = e.locationInWindow();
                if e.r#type() == NSEventType::LeftMouseDown {
                    shared.pdf.down.set(Some(point));
                    return event.as_ptr();
                }
                let Some(hit) = host.hitTest(point) else {
                    return event.as_ptr();
                };
                if let Some(view) = pdf_view_tag(&hit) {
                    let dragged = shared.pdf.down.get().is_some_and(|down| {
                        (down.x - point.x).abs() > 3.0 || (down.y - point.y).abs() > 3.0
                    });
                    let command = e
                        .modifierFlags()
                        .contains(NSEventModifierFlags::NSEventModifierFlagCommand);
                    shared
                        .pdf
                        .clicks
                        .borrow_mut()
                        .push((view, point, dragged, command));
                    (shared.wake)();
                }
            }
            event.as_ptr()
        });
        // SAFETY: Generated binding. AppKit copies the block and keeps it until the
        // monitor is removed (`Drop`).
        self.pdf_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::LeftMouseDown | NSEventMask::LeftMouseUp,
                &block,
            )
        };
    }

    /// Show the cursor at a character, the selection and the matches in PDF view `view`,
    /// in the colours given last ([`WebViews::pdf_style`]), and scroll as `reveal` says.
    pub fn pdf_show(
        &mut self,
        view: ViewId,
        cursor: Option<(usize, usize)>,
        selection: &[crate::PdfSpan],
        matches: &[crate::PdfSpan],
        reveal: crate::PdfReveal,
    ) {
        let colours = self
            .pdf_colours
            .get(&view)
            .copied()
            .unwrap_or(crate::PdfColours {
                midnight: false,
                cursor: 0xff_95_00,
                selection: 0x7f_b2_ff,
                matched: 0xff_e0_66,
                background: 0x80_80_80,
            });
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        let span_selection = |span: &crate::PdfSpan| -> Option<Retained<AnyObject>> {
            let map = found.pages.get(span.page)?;
            let start = *map.utf16.get(span.start)? as usize;
            let end = *map.utf16.get(span.end.min(map.utf16.len() - 1))? as usize;
            if end <= start {
                return None;
            }
            // SAFETY: `pageAtIndex:` (PDFDocument.h) returns a page or nil for an index
            // out of range; `selectionForRange:` (PDFPage.h) takes an NSRange of the
            // page's UTF-16 text and returns a selection or nil.
            unsafe {
                let page: Option<Retained<AnyObject>> =
                    msg_send_id![&*found.document, pageAtIndex: span.page];
                let range = objc2_foundation::NSRange::new(start, end - start);
                msg_send_id![&*page?, selectionForRange: range]
            }
        };
        let combined =
            |spans: &[crate::PdfSpan], rgb: u32, alpha: f64| -> Option<Retained<AnyObject>> {
                let mut all: Option<Retained<AnyObject>> = None;
                for span in spans {
                    let Some(one) = span_selection(span) else {
                        continue;
                    };
                    match &all {
                        // SAFETY: `addSelection:` (PDFSelection.h) takes another selection.
                        Some(all) => unsafe {
                            let _: () = msg_send![&**all, addSelection: &*one];
                        },
                        None => all = Some(one),
                    }
                }
                let all = all?;
                if let Some(colour) = ns_colour(rgb, alpha) {
                    // SAFETY: `setColor:` (PDFSelection.h) takes an NSColor.
                    unsafe {
                        let _: () = msg_send![&*all, setColor: &*colour];
                    }
                }
                Some(all)
            };
        let mut shown: Vec<Retained<AnyObject>> = Vec::new();
        shown.extend(combined(matches, colours.matched, 0.55));
        shown.extend(combined(selection, colours.selection, 0.55));
        let caret = cursor.and_then(|(page, index)| {
            combined(
                &[crate::PdfSpan {
                    page,
                    start: index,
                    end: index + 1,
                }],
                colours.cursor,
                0.75,
            )
        });
        shown.extend(caret.clone());
        let array = NSArray::from_vec(shown);
        // SAFETY: `setHighlightedSelections:` (PDFView.h, macOS 10.13) takes an array of
        // PDFSelection.
        unsafe {
            let _: () = msg_send![&*found.view, setHighlightedSelections: &*array];
        }
        match reveal {
            crate::PdfReveal::Nothing => {}
            crate::PdfReveal::Cursor => {
                if let (Some(caret), Some((page, _))) = (caret, cursor) {
                    self.pdf_reveal_caret(view, &caret, page);
                }
            }
            crate::PdfReveal::Page { page, y } => self.pdf_go_to(view, page, y),
        }
        self.pdf_report_viewport(view, false);
    }

    /// Scroll as little as shows `caret`, a selection on page `page`, with a line to spare.
    fn pdf_reveal_caret(&self, view: ViewId, caret: &AnyObject, page: usize) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // SAFETY: `pageAtIndex:` as above; `boundsForPage:` (PDFSelection.h) returns the
        // rectangle on that page; `convertRect:fromPage:` (PDFView.h) into the view's
        // coordinates; `goToRect:onPage:` scrolls to a rectangle of a page.
        unsafe {
            let pdf_page: Option<Retained<AnyObject>> =
                msg_send_id![&*found.document, pageAtIndex: page];
            let Some(pdf_page) = pdf_page else {
                return;
            };
            let on_page: NSRect = msg_send![caret, boundsForPage: &*pdf_page];
            let in_view: NSRect =
                msg_send![&*found.view, convertRect: on_page, fromPage: &*pdf_page];
            let bounds: NSRect = msg_send![&*found.view, bounds];
            let margin = in_view.size.height;
            let inside = in_view.origin.y - margin >= bounds.origin.y
                && in_view.origin.y + in_view.size.height + margin
                    <= bounds.origin.y + bounds.size.height
                && in_view.origin.x >= bounds.origin.x
                && in_view.origin.x + in_view.size.width <= bounds.origin.x + bounds.size.width;
            if !inside {
                let spare = on_page.size.height * 3.0;
                let rect = NSRect::new(
                    NSPoint::new(on_page.origin.x, on_page.origin.y - spare),
                    NSSize::new(
                        on_page.size.width.max(1.0),
                        on_page.size.height + 2.0 * spare,
                    ),
                );
                let _: () = msg_send![&*found.view, goToRect: rect, onPage: &*pdf_page];
            }
        }
    }

    /// Put height `y` of page `page` (its top for `None`) at the top of the view.
    fn pdf_go_to(&self, view: ViewId, page: usize, y: Option<f32>) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        let Some(class) = AnyClass::get("PDFDestination") else {
            return;
        };
        // SAFETY: `pageAtIndex:` as above; `boundsForBox:` (PDFPage.h) takes a display box
        // (NSInteger); `initWithPage:atPoint:` (PDFDestination.h) a page and a point on
        // it; `goToDestination:` (PDFView.h) a destination.
        unsafe {
            let pdf_page: Option<Retained<AnyObject>> =
                msg_send_id![&*found.document, pageAtIndex: page];
            let Some(pdf_page) = pdf_page else {
                return;
            };
            let bounds: NSRect = msg_send![&*pdf_page, boundsForBox: PDF_MEDIA_BOX];
            let top = y.map_or(bounds.origin.y + bounds.size.height, f64::from);
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![class, alloc];
            let destination: Option<Retained<AnyObject>> = msg_send_id![allocated, initWithPage: &*pdf_page, atPoint: NSPoint::new(bounds.origin.x, top)];
            if let Some(destination) = destination {
                let _: () = msg_send![&*found.view, goToDestination: &*destination];
            }
        }
    }

    /// Scroll PDF view `view` by `screens` of its height (negative: up).
    pub fn pdf_scroll(&mut self, view: ViewId, screens: f64) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // SAFETY: Property reads and NSClipView's `scrollToPoint:` and NSScrollView's
        // `reflectScrolledClipView:` on the views PDFView is made of: its document view,
        // that view's superview (a clip view) and the clip view's superview (the scroll
        // view).
        unsafe {
            let document_view: Option<Retained<NSView>> = msg_send_id![&*found.view, documentView];
            let Some(document_view) = document_view else {
                return;
            };
            let Some(clip) = document_view.superview() else {
                return;
            };
            let visible = clip.bounds();
            let height = document_view.frame().size.height;
            let step = visible.size.height * screens;
            let y = if document_view.isFlipped() {
                visible.origin.y + step
            } else {
                visible.origin.y - step
            };
            let y = y.clamp(0.0, (height - visible.size.height).max(0.0));
            let _: () = msg_send![&*clip, scrollToPoint: NSPoint::new(visible.origin.x, y)];
            if let Some(scroll) = clip.superview() {
                let _: () = msg_send![&*scroll, reflectScrolledClipView: &*clip];
            }
        }
        self.pdf_report_viewport(view, false);
    }

    /// Show the pages of `view` at `factor` of their size, or as wide as the view.
    pub fn pdf_zoom(&mut self, view: ViewId, factor: Option<f64>) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // SAFETY: `setAutoScales:` takes a BOOL, `setScaleFactor:` a CGFloat (PDFView.h).
        unsafe {
            match factor {
                Some(factor) => {
                    let _: () = msg_send![&*found.view, setAutoScales: false];
                    let _: () = msg_send![&*found.view, setScaleFactor: factor];
                }
                None => {
                    let _: () = msg_send![&*found.view, setAutoScales: true];
                }
            }
        }
        self.pdf_report_viewport(view, true);
    }

    /// Pages one after another, or one at a time.
    pub fn pdf_layout(&mut self, view: ViewId, continuous: bool) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        let mode = if continuous {
            PDF_CONTINUOUS
        } else {
            PDF_SINGLE_PAGE
        };
        // SAFETY: `setDisplayMode:` (PDFView.h) takes a PDFDisplayMode (NSInteger).
        unsafe {
            let _: () = msg_send![&*found.view, setDisplayMode: mode];
        }
        self.pdf_report_viewport(view, true);
    }

    /// The colours of `view` from now on, and midnight mode: the clip view's content is
    /// inverted and its hues turned half round, so that colours keep their hue.
    pub fn pdf_style(&mut self, view: ViewId, colours: crate::PdfColours) {
        self.pdf_colours.insert(view, colours);
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // Inverting turns the background into its opposite: give it the opposite, so that
        // it is shown as the theme's.
        let background = if colours.midnight {
            0x00ff_ffff - colours.background
        } else {
            colours.background
        };
        // SAFETY: `setBackgroundColor:` (PDFView.h) takes an NSColor. CIFilter's
        // `filterWithName:` returns a filter or nil, `setValue:forKey:` sets an input;
        // NSView's `setLayerUsesCoreImageFilters:` (a BOOL) and `setContentFilters:` (an
        // array of CIFilter) on a layer-backed view.
        unsafe {
            if let Some(colour) = ns_colour(background, 1.0) {
                let _: () = msg_send![&*found.view, setBackgroundColor: &*colour];
            }
            let mut filters: Vec<Retained<AnyObject>> = Vec::new();
            if colours.midnight {
                if let Some(class) = AnyClass::get("CIFilter") {
                    let invert: Option<Retained<AnyObject>> =
                        msg_send_id![class, filterWithName: &*ns_string("CIColorInvert")];
                    let hue: Option<Retained<AnyObject>> =
                        msg_send_id![class, filterWithName: &*ns_string("CIHueAdjust")];
                    if let (Some(invert), Some(hue)) = (invert, hue) {
                        let angle: Retained<AnyObject> = msg_send_id![
                            objc2::class!(NSNumber),
                            numberWithDouble: std::f64::consts::PI
                        ];
                        let _: () =
                            msg_send![&*hue, setValue: &*angle, forKey: &*ns_string("inputAngle")];
                        filters.push(invert);
                        filters.push(hue);
                    }
                }
            }
            found.clip.setWantsLayer(true);
            let _: () = msg_send![&*found.clip, setLayerUsesCoreImageFilters: true];
            let array = NSArray::from_vec(filters);
            let _: () = msg_send![&*found.clip, setContentFilters: &*array];
        }
    }

    /// Place PDF view `view` as [`WebViews::place_clipped`] places a web view.
    fn pdf_place(&mut self, view: ViewId, rect: [f64; 4], clip: [f64; 4], visible: bool) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // SAFETY: Generated bindings on live views; any frame is valid; the PDF view is an
        // NSView.
        unsafe {
            if !visible {
                if !found.clip.isHidden() {
                    found.clip.setHidden(true);
                }
                return;
            }
            let pdf_view: &NSView = &*(Retained::as_ptr(&found.view).cast::<NSView>());
            let [x, y, width, height] = rect;
            let [cx, cy, cw, ch] = clip;
            let (width, height) = (width.max(1.0), height.max(1.0));
            let (cw, ch) = (cw.max(1.0), ch.max(1.0));
            let host_y = if self.host.isFlipped() {
                cy
            } else {
                self.host.bounds().size.height - cy - ch
            };
            let outer = NSRect::new(NSPoint::new(cx, host_y), NSSize::new(cw, ch));
            let inner_y = if found.clip.isFlipped() {
                y - cy
            } else {
                ch - (y - cy) - height
            };
            let inner = NSRect::new(NSPoint::new(x - cx, inner_y), NSSize::new(width, height));
            if found.clip.frame() != outer {
                found.clip.setFrame(outer);
            }
            if pdf_view.frame() != inner {
                pdf_view.setFrame(inner);
            }
            if found.clip.isHidden() {
                found.clip.setHidden(false);
            }
        }
    }

    /// Where PDF view `view` is, as [`WebViews::frame`] says of a web view.
    fn pdf_frame(&self, view: ViewId) -> Option<([f64; 4], [f64; 2], bool)> {
        let found = self.pdfs.get(&view)?;
        // SAFETY: Property reads of live views; the PDF view is an NSView.
        unsafe {
            let frame = found.clip.frame();
            let y = if self.host.isFlipped() {
                frame.origin.y
            } else {
                self.host.bounds().size.height - frame.origin.y - frame.size.height
            };
            let rect = [frame.origin.x, y, frame.size.width, frame.size.height];
            let pdf_view: &NSView = &*(Retained::as_ptr(&found.view).cast::<NSView>());
            let size = pdf_view.frame().size;
            Some((rect, [size.width, size.height], !found.clip.isHidden()))
        }
    }

    /// Write a picture of what PDF view `view` shows to `path` as a PNG file, drawn by the
    /// view itself into a bitmap (no screen capture), and answer with [`Event::Snapshot`].
    fn pdf_snapshot(&mut self, view: ViewId, path: &Path) {
        let Some(found) = self.pdfs.get(&view) else {
            return;
        };
        // SAFETY: NSView's `bounds`, `bitmapImageRepForCachingDisplayInRect:` (a bitmap
        // or nil) and `cacheDisplayInRect:toBitmapImageRep:` on the live view and the
        // bitmap it made; the bitmap's PNG representation as `png_of` takes it.
        let result = unsafe {
            let pdf_view: &NSView = &*(Retained::as_ptr(&found.view).cast::<NSView>());
            let clip: &NSView = &found.clip;
            let target = if clip.isHidden() { pdf_view } else { clip };
            let bounds = target.bounds();
            match target.bitmapImageRepForCachingDisplayInRect(bounds) {
                Some(bitmap) => {
                    target.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
                    bitmap
                        .representationUsingType_properties(
                            NSBitmapImageFileType::PNG,
                            &NSDictionary::new(),
                        )
                        .map(|png| png.bytes().to_vec())
                        .ok_or_else(|| "the picture could not be encoded".to_owned())
                }
                None => Err("no picture".to_owned()),
            }
        };
        let result =
            result.and_then(|bytes| std::fs::write(path, bytes).map_err(|e| e.to_string()));
        self.shared.push(Event::Snapshot {
            view,
            path: path.to_owned(),
            error: result.err(),
        });
    }
}

/// How far [`pdf_read_page`] got.
enum PdfRead {
    Done((crate::PdfViewEvent, PdfPageMap)),
    /// The budget ran out within the page: the next call goes on.
    More,
    NoPage,
}

/// Read page `index` of `found`'s document: its text, each character's box, its size and
/// links. Stops once `deadline` has passed, after at least a few characters, and goes on
/// where it stopped at the next call.
fn pdf_read_page(found: &mut PdfView, index: usize, deadline: std::time::Instant) -> PdfRead {
    if found.partial.as_ref().is_none_or(|p| p.index != index) {
        // SAFETY: `pageAtIndex:` (PDFDocument.h) returns a page or nil for an index in
        // range; `string` (PDFPage.h) is the page's text or nil.
        let begun = unsafe {
            let page: Option<Retained<AnyObject>> =
                msg_send_id![&*found.document, pageAtIndex: index];
            page.map(|page| {
                let text: Option<Retained<NSString>> = msg_send_id![&*page, string];
                (page, text.map(|t| t.to_string()).unwrap_or_default())
            })
        };
        let Some((page, mut text)) = begun else {
            found.partial = None;
            return PdfRead::NoPage;
        };
        if let Some((cut, _)) = text.char_indices().nth(PDF_PAGE_CHARS_MAX) {
            text.truncate(cut);
        }
        let chars: Vec<char> = text.chars().collect();
        found.partial = Some(PdfPartial {
            index,
            page,
            utf16: crate::pdf::utf16_offsets(&text),
            boxes: Vec::with_capacity(chars.len()),
            chars,
            text,
        });
    }
    let Some(partial) = found.partial.as_mut() else {
        return PdfRead::NoPage;
    };
    let mut done_now = 0usize;
    while partial.boxes.len() < partial.chars.len() {
        if done_now >= 32 && done_now.is_multiple_of(32) && std::time::Instant::now() > deadline {
            return PdfRead::More;
        }
        done_now += 1;
        let at = partial.boxes.len();
        let c = partial.chars[at];
        if crate::pdf::is_line_break(c) {
            partial.boxes.push([0.0; 4]);
            continue;
        }
        // Not `characterBoundsAtIndex:`: its index leaves out the line breaks that
        // `string` has, so from the second line on it gives a later character's box
        // (WV-0060). A selection of the one character is placed by `string`'s index,
        // as the highlights are, and its box is the advance at the type's full height.
        let range = objc2_foundation::NSRange::new(partial.utf16[at] as usize, c.len_utf16());
        // SAFETY: `selectionForRange:` (PDFPage.h) takes an NSRange of the page's text
        // (UTF-16) and returns a selection or nil; `boundsForPage:` (PDFSelection.h) takes
        // a page and returns an NSRect.
        let rect: NSRect = unsafe {
            let selection: Option<Retained<AnyObject>> =
                msg_send_id![&*partial.page, selectionForRange: range];
            match selection {
                Some(selection) => msg_send![&*selection, boundsForPage: &*partial.page],
                None => NSRect::ZERO,
            }
        };
        #[allow(clippy::cast_possible_truncation)]
        partial.boxes.push([
            rect.origin.x as f32,
            rect.origin.y as f32,
            rect.size.width as f32,
            rect.size.height as f32,
        ]);
    }
    let Some(partial) = found.partial.take() else {
        return PdfRead::NoPage;
    };
    // SAFETY: `boundsForBox:` (PDFPage.h) takes a box kind and returns an NSRect.
    let bounds: NSRect = unsafe { msg_send![&*partial.page, boundsForBox: PDF_MEDIA_BOX] };
    let links = pdf_links(&found.document, &partial.page);
    #[allow(clippy::cast_possible_truncation)]
    let size = [bounds.size.width as f32, bounds.size.height as f32];
    PdfRead::Done((
        crate::PdfViewEvent::Page {
            index,
            text: partial.text,
            boxes: partial.boxes,
            size,
            links,
        },
        PdfPageMap {
            utf16: partial.utf16,
        },
    ))
}

#[cfg(test)]
mod keychain_tests {
    use super::{KeyStore, Keychain};
    use crate::jar::{KeyOrigin, Vault};
    use std::path::PathBuf;
    use std::process::Command;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainSetUserInteractionAllowed(allowed: u8) -> i32;
    }

    /// A keychain file of a test's own, made with `security create-keychain` in a fresh
    /// temporary directory and deleted (with `security delete-keychain`, which also takes
    /// it off the search list if it was put there) when the test ends. Never the owner's.
    struct TempKeychain {
        dir: PathBuf,
        file: PathBuf,
    }

    impl TempKeychain {
        fn new(test: &str) -> TempKeychain {
            // A call that would ask the owner fails instead: no test may show a prompt.
            // SAFETY: Takes a boolean and changes a setting of this (test) process only.
            unsafe {
                SecKeychainSetUserInteractionAllowed(0);
            }
            let dir = std::env::temp_dir().join(format!("edom-kc-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("test.keychain-db");
            let made = Command::new("/usr/bin/security")
                .args(["create-keychain", "-p", "edom-test"])
                .arg(&file)
                .status()
                .unwrap();
            assert!(made.success());
            TempKeychain { dir, file }
        }

        fn item(&self, service: &str) -> Keychain {
            Keychain::in_file(service, "cookies", &self.file)
        }

        /// An item made by `/usr/bin/security` itself, as another program would make it.
        fn squat(&self, service: &str, options: &[&str]) {
            let made = Command::new("/usr/bin/security")
                .args(["add-generic-password", "-s", service, "-a", "cookies", "-w"])
                .arg("00".repeat(32))
                .args(options)
                .arg(&self.file)
                .status()
                .unwrap();
            assert!(made.success());
        }
    }

    impl Drop for TempKeychain {
        fn drop(&mut self) {
            let _ = Command::new("/usr/bin/security")
                .arg("delete-keychain")
                .arg(&self.file)
                .status();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn temp_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-kc-jars-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Made, read back, kept with its state, refused when made by another program with an
    /// open access list. Against a temporary keychain file only: needs the security
    /// daemon, so ignored by default. Run with
    /// `cargo test -p edom-webview -- --ignored temporary_keychain`.
    #[test]
    #[ignore = "uses the security daemon, with a temporary keychain file"]
    fn temporary_keychain_item_round_trip() {
        let keychain = TempKeychain::new("round-trip");
        let item = keychain.item("edom test");
        assert_eq!(item.read(), Ok(None));
        let made = item.key().expect("a key is made");
        assert_eq!(made.origin, KeyOrigin::Made);
        assert!(made.state.is_empty());
        let found = item.key().unwrap();
        assert_eq!(found.origin, KeyOrigin::Found);
        assert_eq!(found.key.bytes(), made.key.bytes());
        assert!(item.write(b"again").is_err());

        // The state goes with the key; the key stays.
        item.write_state(&made.key, b"edom-state 1\njar:default\t7\n")
            .unwrap();
        let found = item.key().unwrap();
        assert_eq!(found.key.bytes(), made.key.bytes());
        assert_eq!(found.state, b"edom-state 1\njar:default\t7\n");

        // A vault over it counts the saves, and the next run knows them.
        let dir = temp_dir("round-trip");
        let started = std::time::Instant::now();
        let (vault, notes) = Vault::open(std::sync::Arc::new(item.clone()), &dir).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let jars = crate::jar::Jars::new(&dir);
        for _ in 0..20 {
            jars.save(&vault, "default", &[]).unwrap();
        }
        println!(
            "open and 20 saves with the generation kept in the Keychain: {:?}",
            started.elapsed()
        );
        assert!(vault.take_notes().is_empty());
        let (next, _) = Vault::open(std::sync::Arc::new(item.clone()), &dir).unwrap();
        assert_eq!(next.jar_generation("default"), 27);

        assert_eq!(item.delete(), Ok(true));
        assert_eq!(item.read(), Ok(None));
        assert_eq!(item.delete(), Ok(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A-14: an item another program made, readable by any application or through
    /// `/usr/bin/security`, is refused without its secret being read (no prompt). The
    /// access list of an item edom makes names edom alone.
    #[test]
    #[ignore = "uses the security daemon, with a temporary keychain file"]
    fn temporary_keychain_squatted_items_are_refused() {
        let keychain = TempKeychain::new("squat");
        keychain.squat("edom any", &["-A"]);
        let why = keychain.item("edom any").key().err().unwrap();
        assert!(why.contains("any application may read it"), "{why}");
        // Made by /usr/bin/security for itself (the default without -T).
        keychain.squat("edom tool", &[]);
        let why = keychain.item("edom tool").key().err().unwrap();
        assert!(why.contains("/usr/bin/security may read it"), "{why}");

        let ours = keychain.item("edom ours");
        ours.key().unwrap();
        assert_eq!(ours.access_problems(), Ok(Vec::new()));
        let listed = Command::new("/usr/bin/security")
            .args(["dump-keychain", "-a"])
            .arg(&keychain.file)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&listed.stdout);
        let ours_entry = text
            .split("keychain: ")
            .find(|e| e.contains("\"edom ours\""))
            .unwrap();
        println!("{ours_entry}");
        // Never synchronised; the access list's decrypt entry names one program.
        assert!(!ours_entry.contains("\"sync\"<sint32>=0x00000001"));
        assert!(ours_entry.contains("decrypt"));
    }
}

#[cfg(test)]
mod quarantine_tests {
    /// A download waits in a directory only the owner can read, under one that is not a
    /// link, with a name the file system takes (spec/web/browser-security.md#R71).
    // spec: web/browser-security#R71
    #[test]
    fn a_download_waits_where_only_the_owner_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("edom-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let path = super::download_path_in(&base, &"\u{e9}".repeat(300)).expect("a place");
        let dir = path.parent().unwrap();
        for dir in [dir, dir.parent().unwrap()] {
            let mode = std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.len() <= 240, "{} bytes", name.len());
        std::fs::write(&path, "x").expect("the name is one the file system takes");
        // A link where the directory goes is not followed.
        let other = std::env::temp_dir().join(format!("edom-dl-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&other);
        std::fs::create_dir_all(other.join("target")).unwrap();
        std::os::unix::fs::symlink(other.join("target"), other.join("edom-downloads")).unwrap();
        assert!(super::download_path_in(&other, "a.txt").is_none());
        assert_eq!(std::fs::read_dir(other.join("target")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// SEC-0087: a finished download is marked as from the internet. No window needed.
    // spec: web/browser#R155, web/browser-security#R23
    #[test]
    fn a_download_is_quarantined() {
        let dir = std::env::temp_dir().join(format!("edom-quarantine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("got.sh");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        super::quarantine(&file).unwrap();
        let shown = std::process::Command::new("/usr/bin/xattr")
            .arg("-p")
            .arg("com.apple.quarantine")
            .arg(&file)
            .output()
            .unwrap();
        let value = String::from_utf8_lossy(&shown.stdout);
        // A UUID per download names it (browser-security R23).
        let uuid = value.trim().rsplit(';').next().unwrap_or("");
        assert_eq!(uuid.len(), 36, "{value:?}");
        assert!(
            value.starts_with("0081;") && value.contains(";edom;"),
            "{value:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A download says where it came from, as Finder's "Where from" reads it: the
    /// download's URL and the page's, a binary property list.
    // spec: web/browser-security#R23
    #[test]
    fn a_download_says_where_it_came_from() {
        let dir = std::env::temp_dir().join(format!("edom-wherefrom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("statement.pdf");
        std::fs::write(&file, "%PDF").unwrap();
        super::mark_where_from(
            &file,
            &[
                "https://bank.example/get/1",
                "https://bank.example/statements",
            ],
        )
        .unwrap();
        let shown = std::process::Command::new("/usr/bin/xattr")
            .args(["-px", "com.apple.metadata:kMDItemWhereFroms"])
            .arg(&file)
            .output()
            .unwrap();
        let hex: String = String::from_utf8_lossy(&shown.stdout)
            .split_whitespace()
            .collect();
        let bytes: Vec<u8> = (0..hex.len() / 2)
            .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
            .collect();
        assert!(bytes.starts_with(b"bplist00"), "{hex}");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("https://bank.example/get/1"), "{text:?}");
        assert!(text.contains("https://bank.example/statements"), "{text:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::Clipboard;

    /// A bundle signed by Apple itself names no team: valid, but refused where a team is
    /// required (SEC-0060). Something that is not code is refused. Reads only.
    // spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136
    // spec: web/browser#R137, web/browser#R138
    #[test]
    fn a_signature_must_be_valid_and_name_a_team() {
        use super::verify_code_signature;
        use std::path::Path;
        let calculator = Path::new("/System/Applications/Calculator.app");
        if calculator.exists() {
            assert_eq!(verify_code_signature(calculator, true), Ok(None));
            let refused = verify_code_signature(calculator, false).unwrap_err();
            assert!(refused.contains("no team"), "{refused}");
        }
        if let Ok(appex) = std::env::var("EDOM_TEST_SIGNED_APPEX") {
            let team = verify_code_signature(Path::new(&appex), false);
            println!("{appex}: {team:?}");
            assert!(matches!(team, Ok(Some(_))), "{team:?}");
        }
        assert!(verify_code_signature(Path::new("/nowhere/at/all.appex"), true).is_err());
    }

    /// Looking at the pasteboard happens before every key, so it has to cost nothing next
    /// to the frame budget. Reads only: the user's clipboard is left as it is.
    #[test]
    fn looking_for_a_clipboard_change_is_cheap() {
        let mut clipboard = Clipboard::new();
        let _ = clipboard.changed();
        let started = std::time::Instant::now();
        let mut changes = 0;
        for _ in 0..1000 {
            changes += usize::from(clipboard.changed().is_some());
        }
        let each = started.elapsed() / 1000;
        println!("one look at the pasteboard: {each:?} ({changes} changes seen)");
        assert!(each < std::time::Duration::from_micros(500), "{each:?}");
    }

    /// Marked items are told apart, and edom's concealed writes carry the marker (P-09).
    /// On a pasteboard of the test's own: the general one is the owner's.
    #[test]
    fn concealed_and_transient_items_are_marked_both_ways() {
        let name = format!("local.edom.test.{}", std::process::id());
        let mut other = Clipboard::named(&name);
        let mut ours = Clipboard::named(&name);
        let _ = ours.changed();
        other.put_as_other("hunter2", &["org.nspasteboard.ConcealedType"]);
        let pasted = ours.changed().expect("a change");
        assert_eq!(pasted.text, "hunter2");
        assert!(pasted.marked);
        other.put_as_other("one paste", &["org.nspasteboard.TransientType"]);
        assert!(ours.changed().unwrap().marked);
        other.put_as_other("plain", &[]);
        let pasted = ours.changed().unwrap();
        assert_eq!(pasted.text, "plain");
        assert!(!pasted.marked);

        ours.write("secret again", true);
        assert!(ours
            .types()
            .iter()
            .any(|kind| kind == "org.nspasteboard.ConcealedType"));
        assert_eq!(ours.changed(), None, "our own write is no change");
        let seen = other.changed().unwrap();
        assert_eq!((seen.text.as_str(), seen.marked), ("secret again", true));
        ours.write("not secret", false);
        assert!(!ours
            .types()
            .iter()
            .any(|kind| kind.starts_with("org.nspasteboard.")));
        ours.release();
    }

    /// Files are on the pasteboard as files, an item each, which another application reads
    /// back; edom's own write is no change for it.
    // spec: input/emacs-editing#R98
    #[test]
    fn files_are_written_as_file_urls() {
        let name = format!("local.edom.test.files.{}", std::process::id());
        let mut ours = Clipboard::named(&name);
        let other = Clipboard::named(&name);
        ours.write("text before", false);
        let dir = std::env::temp_dir().join(format!("edom-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = vec![dir.join("a b#\u{e9}.txt"), dir.join("c.pdf")];
        for file in &files {
            std::fs::write(file, "x").unwrap();
        }
        assert!(ours.write_files(&files));
        // The URL may spell a name decomposed (NFD): the same files, as the disk names them.
        let on_disk = |paths: &[std::path::PathBuf]| -> Vec<std::path::PathBuf> {
            paths.iter().map(|p| p.canonicalize().unwrap()).collect()
        };
        assert_eq!(on_disk(&other.files()), on_disk(&files));
        assert!(other.types().iter().any(|kind| kind == "public.file-url"));
        assert_eq!(ours.changed(), None, "our own write is no change");
        ours.write("text after", false);
        assert!(other.files().is_empty());
        ours.release();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A pasteboard emptied by another application (a password manager's clear) is told as
    /// empty text, so the editor forgets the item it held (spec/input/evil.md#R140).
    // spec: input/evil#R140
    #[test]
    fn an_emptied_pasteboard_is_told_as_empty_text() {
        let name = format!("local.edom.test.empty.{}", std::process::id());
        let mut other = Clipboard::named(&name);
        let mut ours = Clipboard::named(&name);
        let _ = ours.changed();
        other.put_as_other("hunter2", &["org.nspasteboard.ConcealedType"]);
        assert!(ours.changed().expect("a change").marked);
        other.clear_as_other();
        let cleared = ours.changed().expect("the clear is a change");
        assert_eq!((cleared.text.as_str(), cleared.marked), ("", false));
        assert_eq!(ours.changed(), None, "told once");
        ours.release();
    }
}

// ----- sharing: the share picker and AirDrop (WV-0056) ------------------------------------
//
// AppKit's `NSSharingService.h` (`NSSharingServicePicker`, `NSSharingService` and their
// delegates) is reached by class name with `msg_send!`, as PDFKit is: the `objc2-app-kit`
// feature `NSSharingService` is not enabled in the workspace. AppKit is linked already
// (`objc2-app-kit`); it is named here for the one constant.

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSSharingServiceNameSendViaAirDrop: &'static NSString;
}

/// `NSUserCancelledError` (`FoundationErrors.h`): the person closed the service's window.
const USER_CANCELLED: isize = 3072;
/// `NSRectEdge` (`NSGeometry.h`, an `NSUInteger`).
const MIN_Y_EDGE: usize = 1;
const MAX_Y_EDGE: usize = 3;

struct ShareIvars {
    request: u64,
    shared: Rc<Shared>,
    /// The window the service's own sheet or panel belongs to.
    window: Retained<NSWindow>,
    /// The subject given to the chosen service (Mail's).
    subject: Option<Retained<NSString>>,
    /// Shares that ended, for [`WebViews::take_events`] to drop.
    ended: Rc<RefCell<Vec<u64>>>,
    done: Cell<bool>,
}

declare_class!(
    /// The delegate of one share: of its picker, and of the service chosen in it (or of
    /// AirDrop's, without a picker).
    struct ShareDelegate;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`), where AppKit calls the delegates of its pickers and
    // services; it does not implement `Drop`.
    unsafe impl ClassType for ShareDelegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomShareDelegate";
    }

    impl DeclaredClass for ShareDelegate {
        type Ivars = ShareIvars;
    }

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for ShareDelegate {}

    // SAFETY: The selectors and types are those of `NSSharingServicePickerDelegate` and
    // `NSSharingServiceDelegate` (`NSSharingService.h`): the picker and a service (nil
    // when the picker closed with nothing chosen); the service, the items and an
    // `NSError`; the service, the items and an `NSSharingContentScope *` (an
    // `NSInteger *`), answered with a window. The objects returned are kept alive by the
    // delegate itself, which outlives the share ([`Shares`]), so returning them unretained
    // is what the headers' (non-owning) returns ask.
    unsafe impl ShareDelegate {
        #[method(sharingServicePicker:delegateForSharingService:)]
        fn delegate_for(&self, _picker: &AnyObject, _service: &AnyObject) -> *mut AnyObject {
            (self as *const Self).cast_mut().cast()
        }

        #[method(sharingServicePicker:didChooseSharingService:)]
        fn chose(&self, _picker: &AnyObject, service: Option<&AnyObject>) {
            match service {
                None => self.end(crate::ShareEnd::Cancelled),
                Some(service) => {
                    if let Some(subject) = &self.ivars().subject {
                        set_share_subject(service, subject);
                    }
                }
            }
        }

        #[method(sharingService:didShareItems:)]
        fn did_share(&self, service: &AnyObject, _items: &AnyObject) {
            self.end(crate::ShareEnd::Shared {
                service: service_title(service),
            });
        }

        #[method(sharingService:didFailToShareItems:error:)]
        fn did_fail(&self, _service: &AnyObject, _items: &AnyObject, error: &NSError) {
            self.end(if error_code(error) == USER_CANCELLED {
                crate::ShareEnd::Cancelled
            } else {
                crate::ShareEnd::Failed(error_text(error))
            });
        }

        #[method(sharingService:sourceWindowForShareItems:sharingContentScope:)]
        fn source_window(
            &self,
            _service: &AnyObject,
            _items: &AnyObject,
            _scope: *mut isize,
        ) -> *mut NSWindow {
            Retained::as_ptr(&self.ivars().window).cast_mut()
        }
    }
);

impl ShareDelegate {
    fn new(mtm: MainThreadMarker, ivars: ShareIvars) -> Retained<ShareDelegate> {
        let this = mtm.alloc::<ShareDelegate>().set_ivars(ivars);
        // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and
        // the ivars are set.
        unsafe { msg_send_id![super(this), init] }
    }

    /// Report the share's end, once.
    fn end(&self, end: crate::ShareEnd) {
        let ivars = self.ivars();
        if ivars.done.replace(true) {
            return;
        }
        ivars.ended.borrow_mut().push(ivars.request);
        ivars.shared.push(Event::Share {
            request: ivars.request,
            end,
        });
    }
}

/// A service's `title` ("AirDrop", "Messages").
fn service_title(service: &AnyObject) -> String {
    if !responds(service, objc2::sel!(title)) {
        return String::new();
    }
    // SAFETY: `title` (`NSSharingService.h`) is an `NSString` property of every service,
    // and the object answers it (checked above).
    let title: Option<Retained<NSString>> = unsafe { msg_send_id![service, title] };
    title.map(|title| title.to_string()).unwrap_or_default()
}

/// Give `service` the subject, if it takes one.
fn set_share_subject(service: &AnyObject, subject: &NSString) {
    if responds(service, objc2::sel!(setSubject:)) {
        // SAFETY: `subject` is a settable `NSString` property of `NSSharingService`, and
        // the object answers the setter (checked above).
        unsafe {
            let _: () = msg_send![service, setSubject: subject];
        }
    }
}

/// A share under way: its delegate (the picker's and the service's references to it are
/// weak) and the picker or the service, kept until it ends.
struct ShareLive {
    _delegate: Retained<ShareDelegate>,
    _sharer: Retained<AnyObject>,
}

#[derive(Default)]
struct Shares {
    live: HashMap<u64, ShareLive>,
    ended: Rc<RefCell<Vec<u64>>>,
}

impl WebViews {
    /// Share `item` with the system's share picker, shown below `anchor` (x, y, width,
    /// height in points from the top-left corner of the window's content view), or
    /// straight to AirDrop. `subject` is given to a service that takes one. The share's
    /// end comes as [`Event::Share`] with `request`; an error here means it never started
    /// (no AirDrop, an item it cannot send).
    pub fn share(
        &mut self,
        request: u64,
        item: &crate::ShareItem,
        subject: Option<&str>,
        anchor: [f64; 4],
        service: crate::ShareService,
    ) -> Result<(), String> {
        let url = match item {
            // SAFETY: A generated constructor with a live string; nil for a string that
            // is no URL.
            crate::ShareItem::Url(url) => unsafe { NSURL::URLWithString(&ns_string(url)) }
                .ok_or_else(|| format!("{url} is not an address AppKit takes"))?,
            crate::ShareItem::File(path) => {
                // SAFETY: A generated constructor with a live string.
                unsafe { NSURL::fileURLWithPath(&ns_string(&path.to_string_lossy())) }
            }
        };
        let items = NSArray::from_vec(vec![url]);
        let delegate = ShareDelegate::new(
            self.mtm,
            ShareIvars {
                request,
                shared: self.shared.clone(),
                window: self.window.clone(),
                subject: subject.map(ns_string),
                ended: self.shares.ended.clone(),
                done: Cell::new(false),
            },
        );
        let sharer = match service {
            crate::ShareService::Picker => self.show_share_picker(&items, &delegate, anchor)?,
            crate::ShareService::AirDrop => {
                let service = Self::airdrop(&items)?;
                if let Some(subject) = &delegate.ivars().subject {
                    set_share_subject(&service, subject);
                }
                // SAFETY: `setDelegate:` and `performWithItems:` (`NSSharingService.h`) on
                // the service, with the delegate (kept in `Shares`: the reference is
                // weak) and an array of URLs the service said it can perform with.
                unsafe {
                    let _: () = msg_send![&*service, setDelegate: &*delegate];
                    let _: () = msg_send![&*service, performWithItems: &*items];
                }
                service
            }
        };
        self.shares.live.insert(
            request,
            ShareLive {
                _delegate: delegate,
                _sharer: sharer,
            },
        );
        Ok(())
    }

    /// AirDrop's service, if it can send `items`.
    fn airdrop(items: &NSArray<NSURL>) -> Result<Retained<AnyObject>, String> {
        let class = AnyClass::get("NSSharingService").ok_or("AppKit has no NSSharingService")?;
        // SAFETY: `sharingServiceNamed:` is a class method of `NSSharingService` taking a
        // service name, the linked constant; it returns nil for a service that is not
        // there. `canPerformWithItems:` takes an array and returns a BOOL.
        unsafe {
            let service: Option<Retained<AnyObject>> =
                msg_send_id![class, sharingServiceNamed: NSSharingServiceNameSendViaAirDrop];
            let service = service.ok_or("AirDrop is not available on this Mac")?;
            let can: bool = msg_send![&*service, canPerformWithItems: items];
            if !can {
                return Err("AirDrop cannot send this now (is AirDrop turned on?)".to_owned());
            }
            Ok(service)
        }
    }

    /// Show the share picker for `items` below `anchor`.
    fn show_share_picker(
        &self,
        items: &NSArray<NSURL>,
        delegate: &ShareDelegate,
        anchor: [f64; 4],
    ) -> Result<Retained<AnyObject>, String> {
        let class = AnyClass::get("NSSharingServicePicker")
            .ok_or("AppKit has no NSSharingServicePicker")?;
        let [x, y, width, height] = anchor;
        // SAFETY: `initWithItems:` is the picker's designated initialiser, given an array;
        // `alloc` is the class's. `setDelegate:` is given the delegate, kept in `Shares`
        // (the reference is weak). `showRelativeToRect:ofView:preferredEdge:` takes a rect
        // in the coordinates of the window's content view, that view, and an `NSRectEdge`.
        // The content view's bounds and flippedness are generated bindings.
        unsafe {
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send_id![class, alloc];
            let picker: Retained<AnyObject> = msg_send_id![allocated, initWithItems: items];
            let _: () = msg_send![&*picker, setDelegate: delegate];
            let flipped = self.host.isFlipped();
            let (width, height) = (width.max(1.0), height.max(1.0));
            let host_y = if flipped {
                y
            } else {
                self.host.bounds().size.height - y - height
            };
            let rect = NSRect::new(NSPoint::new(x, host_y), NSSize::new(width, height));
            // Below the anchor, as one reads the window.
            let edge = if flipped { MAX_Y_EDGE } else { MIN_Y_EDGE };
            let _: () = msg_send![
                &*picker,
                showRelativeToRect: rect,
                ofView: &*self.host,
                preferredEdge: edge
            ];
            Ok(picker)
        }
    }

    /// Drop the shares that ended.
    fn share_take_ended(&mut self) {
        let ended: Vec<u64> = std::mem::take(&mut *self.shares.ended.borrow_mut());
        for request in ended {
            self.shares.live.remove(&request);
        }
    }

    /// How many shares are under way. For tests.
    pub fn shares_open(&self) -> usize {
        self.shares.live.len()
    }
}

// ----- spell checking (NSSpellChecker) ----------------------------------------------------------

/// The system's spell checker, for edom's jinx-mode (decision 0030). Unlike the rest of
/// AppKit, NSSpellChecker's checking and guessing methods may be called from a thread other
/// than the main one: Apple documents the shared checker as usable from secondary threads
/// since macOS 10.6, and edom calls it from a worker so that checking never holds up keys.
/// The `#[ignore]` test below calls it from a test thread. Nothing here learns or forgets
/// words in the system's dictionary: edom keeps its own word list.
pub mod spell {
    use objc2::rc::Retained;
    use objc2_app_kit::NSSpellChecker;
    use objc2_foundation::{NSRange, NSString};

    /// `NSNotFound`.
    const NOT_FOUND: usize = isize::MAX as usize;

    fn checker() -> Retained<NSSpellChecker> {
        // SAFETY: a class method with no arguments, returning the shared instance; see the
        // module's note on threads.
        unsafe { NSSpellChecker::sharedSpellChecker() }
    }

    /// The languages the system can check (`en`, `en_GB`, `de`, ...).
    pub fn languages() -> Vec<String> {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: an accessor of the shared checker; the array is retained.
            let list = unsafe { checker().availableLanguages() };
            list.iter().map(|s| s.to_string()).collect()
        })
    }

    /// `language` as the system names it: itself if it has it, else its base (`en` for
    /// `en_US`), else `None` (the checker's own choice).
    pub fn resolve_language(language: &str) -> Option<String> {
        let have = languages();
        let wanted = language.replace('-', "_");
        if have.contains(&wanted) {
            return Some(wanted);
        }
        let base = wanted.split('_').next().unwrap_or(&wanted).to_owned();
        have.into_iter().any(|l| l == base).then_some(base)
    }

    /// Which of `words` are misspelled in `language` (as [`resolve_language`] gives it):
    /// their indices, in order. One call checks them all, joined by spaces.
    pub fn misspelled(words: &[String], language: Option<&str>) -> Vec<usize> {
        if words.is_empty() {
            return Vec::new();
        }
        let mut starts: Vec<usize> = Vec::with_capacity(words.len());
        let mut joined = String::new();
        let mut at = 0;
        for word in words {
            if !joined.is_empty() {
                joined.push(' ');
                at += 1;
            }
            starts.push(at);
            joined.push_str(word);
            at += word.encode_utf16().count();
        }
        objc2::rc::autoreleasepool(|_| {
            let checker = checker();
            let text = NSString::from_str(&joined);
            let language = language.map(NSString::from_str);
            let len = text.length();
            let mut found = Vec::new();
            let mut offset = 0usize;
            while offset < len {
                // SAFETY: a live string and an offset inside it; `wrap` off, so the search
                // ends at the string's end; tag 0 is the default document; no word count
                // is asked for (a null pointer is allowed).
                let range: NSRange = unsafe {
                    checker.checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                        &text,
                        isize::try_from(offset).unwrap_or(isize::MAX),
                        language.as_deref(),
                        false,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if range.location == NOT_FOUND || range.length == 0 || range.location < offset {
                    break;
                }
                let index = starts.partition_point(|&s| s <= range.location) - 1;
                if found.last() != Some(&index) {
                    found.push(index);
                }
                offset = range.location + range.length;
            }
            found
        })
    }

    /// The system's guesses for `word` in `language`, best first.
    pub fn suggestions(word: &str, language: Option<&str>) -> Vec<String> {
        objc2::rc::autoreleasepool(|_| {
            let text = NSString::from_str(word);
            let range = NSRange::new(0, text.length());
            let language = language.map(NSString::from_str);
            // SAFETY: a live string and a range that is all of it; tag 0 is the default
            // document. The array, if any, is retained.
            let guesses = unsafe {
                checker().guessesForWordRange_inString_language_inSpellDocumentWithTag(
                    range,
                    &text,
                    language.as_deref(),
                    0,
                )
            };
            guesses
                .map(|list| list.iter().map(|s| s.to_string()).collect())
                .unwrap_or_default()
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The real system spell checker, from a thread that is not the main one. Ignored:
        /// it depends on the Mac's dictionaries (run with `--ignored`).
        #[test]
        #[ignore = "uses the system's spell checker"]
        fn the_system_checker_finds_misspellings_and_guesses() {
            let language = resolve_language("en_US");
            assert!(
                language.is_some(),
                "English is available: {:?}",
                languages()
            );
            let words: Vec<String> = ["the", "quikc", "brown", "foxx", "naïve", "don't"]
                .iter()
                .map(|w| (*w).to_owned())
                .collect();
            let bad = std::thread::spawn(move || misspelled(&words, language.as_deref()))
                .join()
                .unwrap();
            assert_eq!(bad, [1, 3]);
            let guesses = suggestions("quikc", resolve_language("en_US").as_deref());
            assert!(guesses.iter().any(|g| g == "quick"), "{guesses:?}");
        }
    }
}

// ----- links and documents from other applications (WV-0057) ------------------------------
//
// winit owns the application delegate, and its delegate (winit 0.30) implements neither
// `application:openURLs:` nor `application:openFiles:`. The Apple events behind them are
// handled here instead, with `NSAppleEventManager` (reached by name, as PDFKit is): `GURL`
// for a URL, `odoc` for files. AppKit installs its own `odoc` handler while it launches, so
// ours are installed when `NSApplicationWillFinishLaunchingNotification` is posted, which
// is after AppKit's and before it dispatches the event that launched the application
// (Apple's "install Apple event handlers in applicationWillFinishLaunching:"). What they
// receive goes to `crate::open`'s queue.

/// `kInternetEventClass` and `kAEGetURL` (`AERegistry.h`): both 'GURL'.
const INTERNET_EVENT_CLASS: u32 = u32::from_be_bytes(*b"GURL");
const GET_URL: u32 = u32::from_be_bytes(*b"GURL");
/// `kCoreEventClass` and `kAEOpenDocuments` (`AppleEvents.h`).
const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
/// `keyDirectObject` (`AEDataModel.h`).
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
/// The most items one `odoc` event is read for; the rest are dropped.
const OPEN_EVENT_ITEMS: isize = 1024;
/// The longest URL taken from a `GURL` event, in bytes; a longer one is dropped.
const OPEN_URL_LIMIT: usize = 64 * 1024;

declare_class!(
    /// Receives the `GURL` and `odoc` Apple events, and the notification after which it
    /// installs itself for them.
    struct OpenEventHandler;

    // SAFETY: `NSObject` has no subclassing requirements; the class is only used on the
    // main thread (`MainThreadOnly`), where the notification is posted and AppKit
    // dispatches Apple events; it does not implement `Drop`.
    unsafe impl ClassType for OpenEventHandler {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "EdomOpenEventHandler";
    }

    impl DeclaredClass for OpenEventHandler {}

    // SAFETY: `NSObjectProtocol` has no requirements beyond being an `NSObject`.
    unsafe impl NSObjectProtocol for OpenEventHandler {}

    // SAFETY: `willFinishLaunching:` is the selector given to the notification center,
    // which passes the notification. The two handlers have the signature
    // `NSAppleEventManager.h` asks of an event handler's selector: the event and the
    // reply, both `NSAppleEventDescriptor`s.
    unsafe impl OpenEventHandler {
        #[method(willFinishLaunching:)]
        fn will_finish_launching(&self, _notification: &NSNotification) {
            self.install();
        }

        #[method(handleGetURL:withReplyEvent:)]
        fn get_url(&self, event: &AnyObject, _reply: &AnyObject) {
            if let Some(url) = get_url_of(event) {
                crate::open::push(crate::OpenRequest {
                    urls: vec![url],
                    files: Vec::new(),
                });
            }
        }

        #[method(handleOpenDocuments:withReplyEvent:)]
        fn open_documents(&self, event: &AnyObject, _reply: &AnyObject) {
            crate::open::push(crate::OpenRequest {
                urls: Vec::new(),
                files: files_of(event),
            });
        }
    }
);

impl OpenEventHandler {
    /// Be the handler of `GURL` and `odoc` from now on.
    fn install(&self) {
        let Some(class) = AnyClass::get("NSAppleEventManager") else {
            return;
        };
        // SAFETY: `+sharedAppleEventManager` and
        // `setEventHandler:andSelector:forEventClass:andEventID:` (`NSAppleEventManager.h`):
        // a handler object, a selector it implements with the signature above, and two
        // `FourCharCode`s (`UInt32`), on the main thread. The manager does not retain the
        // handler; it is never freed ([`listen_for_open_events`]).
        unsafe {
            let manager: Option<Retained<AnyObject>> = msg_send_id![class, sharedAppleEventManager];
            let Some(manager) = manager else {
                return;
            };
            let _: () = msg_send![&*manager, setEventHandler: self, andSelector: objc2::sel!(handleGetURL:withReplyEvent:), forEventClass: INTERNET_EVENT_CLASS, andEventID: GET_URL];
            let _: () = msg_send![&*manager, setEventHandler: self, andSelector: objc2::sel!(handleOpenDocuments:withReplyEvent:), forEventClass: CORE_EVENT_CLASS, andEventID: OPEN_DOCUMENTS];
        }
    }
}

/// The URL of a `GURL` event: its direct object as a string.
fn get_url_of(event: &AnyObject) -> Option<String> {
    // SAFETY: `paramDescriptorForKeyword:` takes an `AEKeyword` (`UInt32`) and returns an
    // optional descriptor; `stringValue` an optional string (`NSAppleEventDescriptor.h`).
    // `event` is the live descriptor AppKit passed to the handler.
    let text: Option<Retained<NSString>> = unsafe {
        let direct: Option<Retained<AnyObject>> =
            msg_send_id![event, paramDescriptorForKeyword: DIRECT_OBJECT];
        match direct {
            Some(direct) => msg_send_id![&*direct, stringValue],
            None => None,
        }
    };
    let url = text?.to_string();
    (!url.is_empty() && url.len() <= OPEN_URL_LIMIT).then_some(url)
}

/// The files of an `odoc` event: its direct object, a list of file references (or one),
/// as paths. Items that are not files are left out.
fn files_of(event: &AnyObject) -> Vec<PathBuf> {
    // SAFETY: `paramDescriptorForKeyword:` as in `get_url_of`; `numberOfItems` returns an
    // `NSInteger` (0 for a descriptor that is not a list); `descriptorAtIndex:` takes a
    // one-based `NSInteger` within it and returns an optional descriptor; `fileURLValue`
    // (macOS 10.11) returns an optional URL, the item coerced to `typeFileURL`, nil when
    // it is not a file. All on descriptors that live through the call.
    let urls: Vec<Retained<NSURL>> = unsafe {
        let direct: Option<Retained<AnyObject>> =
            msg_send_id![event, paramDescriptorForKeyword: DIRECT_OBJECT];
        let Some(direct) = direct else {
            return Vec::new();
        };
        let count: isize = msg_send![&*direct, numberOfItems];
        let items: Vec<Retained<AnyObject>> = if count <= 0 {
            vec![direct]
        } else {
            (1..=count.min(OPEN_EVENT_ITEMS))
                .filter_map(|index| msg_send_id![&*direct, descriptorAtIndex: index])
                .collect()
        };
        items
            .iter()
            .filter_map(|item| msg_send_id![&**item, fileURLValue])
            .collect()
    };
    urls.iter().filter_map(|url| file_path_of(url)).collect()
}

/// The path of a `file:` URL.
fn file_path_of(url: &NSURL) -> Option<PathBuf> {
    // SAFETY: Property reads of a live URL.
    let path = unsafe {
        if !url.isFileURL() {
            return None;
        }
        url.path()
    }?;
    let path = PathBuf::from(path.to_string());
    path.is_absolute().then_some(path)
}

/// Install the `GURL` and `odoc` handlers when the application finishes launching, or at
/// once if it has (`crate::open::listen`). Only once; `false` off the main thread.
pub(crate) fn listen_for_open_events() -> bool {
    thread_local! {
        static HANDLER: RefCell<Option<Retained<OpenEventHandler>>> = const { RefCell::new(None) };
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    if HANDLER.with(|slot| slot.borrow().is_some()) {
        return true;
    }
    let this = mtm.alloc::<OpenEventHandler>().set_ivars(());
    // SAFETY: `NSObject`'s `init` is the designated initialiser of the superclass and the
    // ivars (none) are set.
    let handler: Retained<OpenEventHandler> = unsafe { msg_send_id![super(this), init] };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: `isRunning` is a property read on the main thread (`mtm`).
    let launched: bool = unsafe { msg_send![&app, isRunning] };
    if launched {
        handler.install();
    } else {
        // SAFETY: `+defaultCenter` and `addObserver:selector:name:object:` with a live
        // observer, a selector it implements taking the notification, AppKit's name, and
        // no object, on the main thread. The center does not retain the observer; it is
        // kept below and never freed (it must outlive every event).
        unsafe {
            let center: Option<Retained<AnyObject>> = AnyClass::get("NSNotificationCenter")
                .and_then(|class| msg_send_id![class, defaultCenter]);
            let Some(center) = center else {
                return false;
            };
            let _: () = msg_send![&*center, addObserver: &*handler, selector: objc2::sel!(willFinishLaunching:), name: objc2_app_kit::NSApplicationWillFinishLaunchingNotification, object: std::ptr::null::<AnyObject>()];
        }
    }
    HANDLER.with(|slot| *slot.borrow_mut() = Some(handler));
    true
}
