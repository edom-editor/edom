//! The shell's web host: WKWebViews kept in step with the engine's web surfaces.
//!
//! The engine says which web surfaces exist, where each belongs and which has the keyboard
//! ([`Engine::web_surfaces`]), and what to do with them ([`Engine::take_web_commands`]);
//! this module obeys with `edom-webview` and reports what the views do back to the engine
//! ([`Engine::web_event`], [`Engine::web_navigation`]). There is no browsing logic here.
//!
//! **Keys.** A key press reaches AppKit's key monitor before any view. The monitor asks the
//! [`KeyGate`], a copy of the editor's answer to "does a page have the keyboard, and which
//! keys does edom keep then?", refreshed after everything the engine does. A key for edom
//! is given to winit's view and arrives as an ordinary key event; a key for the page is
//! given to its web view. The gate is a copy because the monitor runs inside AppKit's
//! event dispatch, where the engine cannot be borrowed.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use edom_webview::{
    Answer, Config, Event, ExtensionGrants, ExtensionQuestion, KeyTarget, Phase, Question,
    TabAction, ViewId, WebViews, EXTENSION_POPUP_VIEW,
};
pub use edom_webview::{Clipboard, Pasted};
use petra::edom_core::{
    FrameId, WebAnswer, WebEdit, WebExtensionCommand, WebExtensionEvent, WebExtensionFound,
    WebExtensionManifest, WebExtensionQuestion, WebExtensionTabAction, WebQuestion,
    EXTENSION_SCHEME,
};
use petra::{BufferId, Engine, KeyChord, RuleListEvent, WebCommand, WebEvent, WebPhase};

use crate::app::WebData;
use crate::cookies::Cookies;
use crate::keys::{appkit_key, chord_from_appkit};

/// Who gets a key press, as of the last time the engine was asked.
#[derive(Debug, Default)]
struct KeyGate {
    /// The page that has the keyboard.
    owner: Option<ViewId>,
    /// The keys edom keeps while a page has the keyboard.
    kept: Vec<KeyChord>,
    /// The page that keeps the system's keyboard focus while the editor gets the keys
    /// (WV-0062).
    focus_kept: Option<ViewId>,
}

/// Something a web view reported that only a test script cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Snapshot {
        path: PathBuf,
        error: Option<String>,
    },
    Message {
        buffer: BufferId,
        body: String,
    },
}

pub struct WebHost {
    views: WebViews,
    gate: Rc<RefCell<KeyGate>>,
    /// The surfaces that have a view.
    live: HashSet<ViewId>,
    /// Which page had the keyboard after the last sync.
    owner: Option<ViewId>,
    notes: Vec<Note>,
    /// Keep the script's messages for a test script that records them.
    pub keep_messages: bool,
    /// Print what the views report to standard error (`EDOM_WEB_TRACE` is set).
    trace: bool,
    /// The window's scale factor at the last sync.
    scale: f64,
    /// For test scripts: how many progress reports each view made, and the largest.
    progress: std::collections::HashMap<ViewId, (u32, u16)>,
    /// The profiles' cookies between runs; `None` until [`WebHost::start_cookies`].
    cookies: Option<Cookies>,
    /// The Safari web extensions found, once the thread that looks for them is done
    /// ([`WebHost::start_extensions`]).
    found: Option<std::sync::mpsc::Receiver<Vec<edom_webview::FoundExtension>>>,
    /// The private directory PDFs from the web are downloaded into (WV-0054): made at
    /// start, 0700, and removed with everything in it when the host goes.
    pdf_dir: Option<PathBuf>,
    /// Copies of files shared under a name of their own (WV-0056).
    staging: crate::share::Staging,
    /// Commands kept, in order, until the profiles' site data is in place (WV-0059).
    held: Held,
}

/// Make the private directory for downloaded PDFs: under the user's temporary directory,
/// readable by this user only, named for this process.
fn make_pdf_dir() -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = std::env::temp_dir().join(format!("edom-pdf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    Some(dir)
}

/// The commands that wait while the key is read and a profile's site data may still be put
/// in place (WV-0059): a profile whose store may be WebKit's persistent store must not
/// have its store made before then, so nothing that makes it (a view, an extension
/// controller, a site data listing) runs early. What comes after a kept command and is
/// about the same page, and every extension command after a kept one, waits too, so the
/// order is the editor's.
#[derive(Default)]
struct Held {
    commands: Vec<WebCommand>,
    /// The pages whose `Open` waits.
    buffers: HashSet<BufferId>,
    /// An extension command waits: the ones after it wait too.
    extensions: bool,
}

/// The page a command is about, for the commands that are about one page.
fn command_buffer(command: &WebCommand) -> Option<BufferId> {
    match command {
        WebCommand::Open { buffer, .. }
        | WebCommand::Go { buffer, .. }
        | WebCommand::Reload { buffer }
        | WebCommand::ReloadFromOrigin { buffer }
        | WebCommand::Edit { buffer, .. }
        | WebCommand::Stop { buffer }
        | WebCommand::Close { buffer }
        | WebCommand::Eval { buffer, .. }
        | WebCommand::Find { buffer, .. }
        | WebCommand::Zoom { buffer, .. }
        | WebCommand::KeyScroll { buffer, .. }
        | WebCommand::Key { buffer, .. }
        | WebCommand::CapturePdf { buffer, .. }
        | WebCommand::OpenPdf { buffer, .. }
        | WebCommand::Tell { buffer, .. } => Some(*buffer),
        WebCommand::Extension(command) => match command {
            WebExtensionCommand::TabOpened { buffer, .. } => *buffer,
            WebExtensionCommand::Activate { buffer }
            | WebExtensionCommand::TabChanged { buffer, .. }
            | WebExtensionCommand::ShowPopup { buffer, .. } => Some(*buffer),
            _ => None,
        },
        WebCommand::FetchSiteData { .. }
        | WebCommand::OpenExternally { .. }
        | WebCommand::ClearSiteData { .. }
        | WebCommand::SetRuleLists { .. }
        | WebCommand::Answer { .. }
        | WebCommand::SetCertificatePins { .. } => None,
    }
}

/// The profile whose store a command would make, if any.
fn command_profile(command: &WebCommand) -> Option<&str> {
    match command {
        WebCommand::Open { profile, .. }
        | WebCommand::FetchSiteData { profile }
        | WebCommand::ClearSiteData { profile, .. } => Some(profile),
        WebCommand::Extension(WebExtensionCommand::Start { profile, .. }) => Some(profile),
        WebCommand::Extension(WebExtensionCommand::Stop { profile, .. }) => profile.as_deref(),
        _ => None,
    }
}

impl Held {
    /// The commands kept, once nothing need wait any more.
    fn release(&mut self, cookies: Option<&Cookies>) -> Vec<WebCommand> {
        if cookies.is_some_and(Cookies::waiting) {
            return Vec::new();
        }
        self.buffers.clear();
        self.extensions = false;
        std::mem::take(&mut self.commands)
    }

    /// Whether `command` waits (and if so, what comes after it that must wait too).
    fn keep(&mut self, command: &WebCommand, cookies: Option<&Cookies>) -> bool {
        let Some(cookies) = cookies.filter(|cookies| cookies.waiting()) else {
            return false;
        };
        let buffer = command_buffer(command);
        let extension = matches!(command, WebCommand::Extension(_));
        let keep = command_profile(command).is_some_and(|profile| cookies.holds_views(profile))
            || buffer.is_some_and(|buffer| self.buffers.contains(&buffer))
            || (extension && self.extensions);
        if keep {
            if let WebCommand::Open { buffer, .. } = command {
                self.buffers.insert(*buffer);
            }
            self.extensions |= extension;
        }
        keep
    }
}

impl Drop for WebHost {
    fn drop(&mut self) {
        if let Some(dir) = self.pdf_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl WebHost {
    /// A web host for the application's window. `wake` is called when a view has reported
    /// something; the caller then calls [`WebHost::pump`] from its event loop. `None` if
    /// there is no window to put views in.
    pub fn new(inspectable: bool, wake: impl Fn() + 'static) -> Option<WebHost> {
        let config = Config {
            user_script: Engine::web_user_script().to_owned(),
            inspectable,
        };
        let mut views = WebViews::new(config, wake)?;
        let gate: Rc<RefCell<KeyGate>> = Rc::default();
        let shared = gate.clone();
        let escape = KeyChord::named(petra::NamedKey::Escape);
        views.set_key_filter(move |key, _focused| {
            let gate = shared.borrow();
            match (gate.owner, chord_from_appkit(key)) {
                (None, _) if gate.focus_kept.is_some() => KeyTarget::HostKeepingFocus,
                (None, _) => KeyTarget::Host,
                // ESC takes the keyboard back but leaves the page its focus: the editor
                // moves the keyboard (`sync`) if it wants to (WV-0062).
                (Some(_), Some(chord)) if chord == escape && gate.kept.contains(&chord) => {
                    KeyTarget::HostKeepingFocus
                }
                (Some(_), Some(chord)) if gate.kept.contains(&chord) => KeyTarget::Host,
                (Some(owner), _) => KeyTarget::View(owner),
            }
        });
        let pdf_dir = make_pdf_dir();
        views.set_pdf_downloads(pdf_dir.clone());
        Some(WebHost {
            views,
            gate,
            live: HashSet::new(),
            owner: None,
            notes: Vec::new(),
            keep_messages: false,
            trace: std::env::var_os("EDOM_WEB_TRACE").is_some(),
            scale: 1.0,
            progress: std::collections::HashMap::new(),
            cookies: None,
            found: None,
            pdf_dir,
            staging: crate::share::Staging::for_process(),
            held: Held::default(),
        })
    }

    /// Remove `path`, a PDF this host downloaded, if it is in the host's directory.
    fn remove_download(&self, path: &std::path::Path) {
        if self
            .pdf_dir
            .as_deref()
            .is_some_and(|dir| path.parent() == Some(dir))
        {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Obey what the PDF buffers ask of their views.
    fn pdf_commands(&mut self, engine: &mut Engine) {
        use petra::edom_core::{PdfCommand, PdfReveal};
        let span = |range: &petra::edom_core::PdfRange| edom_webview::PdfSpan {
            page: range.page,
            start: range.start,
            end: range.end,
        };
        for command in engine.take_pdf_commands() {
            match command {
                PdfCommand::Open { buffer, path } => {
                    self.views.pdf_open(buffer, &path);
                    self.live.insert(buffer);
                }
                PdfCommand::Close { buffer, delete } => {
                    self.views.pdf_close(buffer);
                    self.live.remove(&buffer);
                    if let Some(path) = delete {
                        self.remove_download(&path);
                    }
                }
                PdfCommand::Show {
                    buffer,
                    cursor,
                    selection,
                    matches,
                    reveal,
                } => {
                    let selection: Vec<_> = selection.iter().map(span).collect();
                    let matches: Vec<_> = matches.iter().map(span).collect();
                    let reveal = match reveal {
                        PdfReveal::Nothing => edom_webview::PdfReveal::Nothing,
                        PdfReveal::Cursor => edom_webview::PdfReveal::Cursor,
                        PdfReveal::Page { page, y } => edom_webview::PdfReveal::Page { page, y },
                    };
                    self.views.pdf_show(
                        buffer,
                        cursor.map(|pos| (pos.page, pos.index)),
                        &selection,
                        &matches,
                        reveal,
                    );
                }
                PdfCommand::Scroll { buffer, screens } => self.views.pdf_scroll(buffer, screens),
                PdfCommand::Zoom { buffer, percent } => self
                    .views
                    .pdf_zoom(buffer, percent.map(|percent| f64::from(percent) / 100.0)),
                PdfCommand::Layout { buffer, continuous } => {
                    self.views.pdf_layout(buffer, continuous);
                }
                PdfCommand::Reload { buffer, path } => self.views.pdf_reload(buffer, &path),
                PdfCommand::Style { buffer, style } => self.views.pdf_style(
                    buffer,
                    edom_webview::PdfColours {
                        midnight: style.midnight,
                        cursor: style.cursor,
                        selection: style.selection,
                        matched: style.matched,
                        background: style.background,
                    },
                ),
            }
        }
    }

    /// Start the shares the engine asks for: the system's share picker below the anchor,
    /// or AirDrop, with a copy of a file under the name asked for (WV-0056).
    fn share_requests(&mut self, engine: &mut Engine, scale: f64) {
        use petra::edom_core::{ShareItem, ShareOutcome, ShareService};
        for order in engine.take_share_requests() {
            let request = order.request;
            let item = match &request.item {
                ShareItem::Url(url) => edom_webview::ShareItem::Url(url.clone()),
                ShareItem::File { path, name } => {
                    match self.staging.stage(request.id, path, name) {
                        Ok(path) => edom_webview::ShareItem::File(path),
                        Err(error) => {
                            engine.share_finished(
                                request.id,
                                ShareOutcome::Failed(format!("could not copy it: {error}")),
                            );
                            continue;
                        }
                    }
                }
            };
            let anchor = order.anchor;
            let anchor =
                [anchor.x, anchor.y, anchor.width, anchor.height].map(|n| f64::from(n) / scale);
            let service = match request.service {
                ShareService::Picker => edom_webview::ShareService::Picker,
                ShareService::AirDrop => edom_webview::ShareService::AirDrop,
            };
            if self.trace {
                crate::trace!(
                    "share {}: {item:?} by {service:?} at {anchor:?}",
                    request.id
                );
            }
            if let Err(error) = self.views.share(
                request.id,
                &item,
                request.subject.as_deref(),
                anchor,
                service,
            ) {
                self.staging.ended(request.id, std::time::Instant::now());
                engine.share_finished(request.id, ShareOutcome::Failed(error));
            }
        }
    }

    /// Hand what a PDF view did to the engine.
    fn pdf_event(engine: &mut Engine, view: ViewId, event: edom_webview::PdfViewEvent) {
        use edom_webview::{PdfTarget, PdfViewEvent};
        use petra::edom_core::{
            PdfEvent, PdfLink, PdfLinkTarget, PdfOutlineItem, PdfPageText, PdfPos, PdfRect,
            PdfViewport,
        };
        let event = match event {
            PdfViewEvent::Opened {
                pages,
                outline,
                title,
            } => PdfEvent::Opened {
                pages,
                outline: outline
                    .into_iter()
                    .map(|entry| PdfOutlineItem {
                        title: entry.title,
                        depth: entry.depth,
                        page: entry.page,
                        y: entry.y,
                    })
                    .collect(),
                title,
            },
            PdfViewEvent::Page {
                index,
                text,
                boxes,
                size,
                links,
            } => PdfEvent::Page {
                index,
                text: PdfPageText {
                    text,
                    boxes: boxes
                        .into_iter()
                        .map(|[x, y, w, h]| PdfRect::new(x, y, w, h))
                        .collect(),
                    width: size[0],
                    height: size[1],
                    links: links
                        .into_iter()
                        .map(|link| PdfLink {
                            rect: PdfRect::new(
                                link.rect[0],
                                link.rect[1],
                                link.rect[2],
                                link.rect[3],
                            ),
                            target: match link.target {
                                PdfTarget::Url(url) => PdfLinkTarget::Url(url),
                                PdfTarget::Page { page, y } => PdfLinkTarget::Page { page, y },
                            },
                        })
                        .collect(),
                },
            },
            PdfViewEvent::Failed { message } => PdfEvent::Failed { message },
            PdfViewEvent::Viewport { top, bottom, scale } => {
                engine.pdf_event(view, PdfEvent::Scale(scale));
                PdfEvent::Viewport(PdfViewport {
                    top_page: top.0,
                    top_y: top.1,
                    bottom_page: bottom.0,
                    bottom_y: bottom.1,
                })
            }
            PdfViewEvent::Click { page, x, y } => PdfEvent::Click { page, x, y },
            PdfViewEvent::CommandClick { page, x, y } => PdfEvent::SyncClick { page, x, y },
            PdfViewEvent::Selected { start, end } => PdfEvent::Selected {
                start: PdfPos {
                    page: start.0,
                    index: start.1,
                },
                end: PdfPos {
                    page: end.0,
                    index: end.1,
                },
            },
            PdfViewEvent::Link { url } => PdfEvent::Link { url },
        };
        engine.pdf_event(view, event);
    }

    /// Bring the views in line with the engine: obey its commands, place and show the
    /// surfaces it lists, destroy the ones it no longer lists, and give the keyboard to
    /// the surface that has it. `scales` has each frame's scale factor (the engine's
    /// rectangles are in physical pixels of the frame's window, AppKit's in points); a
    /// surface is placed in its frame's window (WIN-0018).
    pub fn sync(&mut self, engine: &mut Engine, scales: &[(FrameId, f64)]) {
        let scale_of = |frame: FrameId| {
            scales
                .iter()
                .find(|(id, _)| *id == frame)
                .map(|(_, scale)| *scale)
                .filter(|scale| *scale > 0.0)
                .or(scales.first().map(|(_, scale)| *scale))
                .filter(|scale| *scale > 0.0)
                .unwrap_or(1.0)
        };
        let scale = scale_of(engine.editor().focused_frame());
        self.pdf_commands(engine);
        self.share_requests(engine, scale);
        let mut commands = self.held.release(self.cookies.as_ref());
        commands.extend(engine.take_web_commands());
        for command in commands {
            if self.held.keep(&command, self.cookies.as_ref()) {
                self.held.commands.push(command);
                continue;
            }
            match command {
                WebCommand::Open {
                    buffer,
                    url,
                    profile,
                } => {
                    if self.cookies.is_none() {
                        // No jars in this run: the profile needs nothing before loading.
                        self.views.open_profile(&profile, &[]);
                    }
                    // An extension's own page is shown by a view made from the
                    // extension's configuration, with no script of edom's (WV-0038).
                    let own = url.starts_with(&format!("{EXTENSION_SCHEME}:"));
                    if own {
                        if !self.views.create_extension_page(buffer, &profile, &url) {
                            engine
                                .editor_mut()
                                .set_message(format!("No extension serves {url} here"));
                            continue;
                        }
                    } else {
                        let prelude = petra::edom_core::web_profile_script(&profile);
                        // A private page's view runs with Lockdown Mode's limits while
                        // the owner leaves `web-private-lockdown` on.
                        self.views
                            .set_private_lockdown(engine.editor().web_private_lockdown());
                        self.views.set_fullscreen(engine.editor().web_fullscreen());
                        self.views.create(buffer, &profile, prelude);
                    }
                    self.live.insert(buffer);
                    self.views.load(buffer, &url);
                }
                WebCommand::Go { buffer, steps } => self.views.go(buffer, steps),
                WebCommand::Reload { buffer } => self.views.reload(buffer),
                WebCommand::ReloadFromOrigin { buffer } => self.views.reload_from_origin(buffer),
                WebCommand::Edit { buffer, action } => self.views.edit(
                    buffer,
                    match action {
                        WebEdit::Copy => edom_webview::EditAction::Copy,
                        WebEdit::Cut => edom_webview::EditAction::Cut,
                        WebEdit::Paste => edom_webview::EditAction::Paste,
                        WebEdit::SelectAll => edom_webview::EditAction::SelectAll,
                    },
                ),
                WebCommand::Stop { buffer } => self.views.stop(buffer),
                WebCommand::Close { buffer } => {
                    self.views.destroy(buffer);
                    self.live.remove(&buffer);
                }
                WebCommand::Eval { buffer, script } => self.views.eval(buffer, &script),
                WebCommand::Tell { buffer, message } => self.views.tell(buffer, &message),
                WebCommand::Find {
                    buffer,
                    text,
                    backwards,
                } => self.views.find(buffer, &text, backwards),
                WebCommand::Zoom { buffer, percent } => {
                    self.views.set_zoom(buffer, f64::from(percent) / 100.0);
                }
                WebCommand::KeyScroll {
                    buffer,
                    down,
                    pressed,
                    repeat,
                } => self.views.key_scroll(buffer, down, pressed, repeat),
                WebCommand::Key { buffer, chord } => {
                    if let Some(key) = appkit_key(chord) {
                        self.views.send_key(buffer, &key);
                    }
                }
                WebCommand::SetRuleLists { lists } => self.views.set_rule_lists(
                    lists.into_iter().map(|list| (list.id, list.json)).collect(),
                    petra::edom_core::blocker::RULE_LIST_PREFIX,
                ),
                WebCommand::FetchSiteData { profile } => self.views.fetch_site_data(&profile),
                WebCommand::ClearSiteData { profile, site } => {
                    self.views.clear_site_data(&profile, site.as_deref());
                    // Site data sealed and not in place this run: a whole clear removes the
                    // sealed copies, so the next start brings nothing back; one site's
                    // cannot be taken out of them, which is said (spec/web/browser.md#R204).
                    if let Some(cookies) = self.cookies.as_mut() {
                        match site.as_deref() {
                            None => {
                                if let Err(why) = cookies.forget_unplaced(&profile) {
                                    engine.editor_mut().set_message(format!(
                                        "The sealed copy of the {profile} profile's site data \
                                         could not be removed, and the next start brings it \
                                         back: {why}"
                                    ));
                                }
                            }
                            Some(site) if cookies.site_data_unplaced(&profile) => {
                                engine.editor_mut().set_message(format!(
                                    "Cleared {site} for this run only: the sealed copy of the \
                                     {profile} profile's site data keeps it, and the next start \
                                     brings it back (clear the whole profile to forget it)"
                                ));
                            }
                            Some(_) => {}
                        }
                    }
                    // A profile cleared whole loses its earlier copies too
                    // (spec/web/browser.md#R202).
                    if site.is_none() {
                        if let Some(cookies) = self.cookies.as_ref() {
                            if let Err(why) = cookies.forget_backups(&profile) {
                                crate::say!(
                                    "web: the earlier copies of {profile}'s site data: {why}"
                                );
                            }
                        }
                    }
                }
                WebCommand::Answer { request, answer } => {
                    let answer = answer.map(|answer| match answer {
                        WebAnswer::Yes(yes) => Answer::Yes(yes),
                        WebAnswer::Done => Answer::Done,
                        WebAnswer::Text(text) => Answer::Text(text),
                        WebAnswer::Files(files) => Answer::Files(files),
                    });
                    self.views.answer(request, answer.as_ref());
                }
                WebCommand::Extension(command) => self.extension_command(engine, command),
                WebCommand::SetCertificatePins { profile, pins } => {
                    self.views.set_certificate_pins(&profile, pins);
                }
                WebCommand::CapturePdf { buffer, on } => self.views.set_capture_pdf(buffer, on),
                WebCommand::OpenPdf { buffer, url } => self.views.open_pdf(buffer, &url),
                WebCommand::OpenExternally { url, application } => {
                    if let Err(why) = edom_webview::open_in_application(&url, &application) {
                        engine
                            .editor_mut()
                            .set_message(format!("Not opened in another browser: {why}"));
                    }
                }
            }
        }

        let surfaces = engine.web_surfaces();
        self.scale = scale;
        let mut listed = HashSet::new();
        let mut owner = None;
        for surface in &surfaces {
            listed.insert(surface.id);
            if !self.live.contains(&surface.id) {
                continue;
            }
            let scale = scale_of(surface.frame);
            let points = |rect: petra::Rect| {
                [rect.x, rect.y, rect.width, rect.height].map(|n| f64::from(n) / scale)
            };
            self.views.place_in(
                surface.frame,
                surface.id,
                points(surface.rect),
                points(surface.clip),
                &surface
                    .over
                    .into_iter()
                    .flatten()
                    .map(points)
                    .collect::<Vec<_>>(),
                surface.visible,
            );
            if surface.has_keys && surface.visible {
                owner = Some(surface.id);
            }
        }
        let gone: Vec<ViewId> = self.live.difference(&listed).copied().collect();
        for view in gone {
            self.views.destroy(view);
            self.views.pdf_close(view);
            self.live.remove(&view);
        }

        // The keyboard moves when the editor says so, not on every sync: a click into the
        // page gives the web view the keyboard before the editor has heard of it.
        let editor = engine.editor();
        let pending = !editor.pending_keys().is_empty();
        let owner = owner.filter(|_| !pending);
        // An extension's popup has the keyboard while it is shown and no prompt is open;
        // edom keeps the keys that take it away.
        self.views.place_extension_popup();
        let popup = editor.web_extension_popup_has_keys();
        let owner = if popup {
            Some(EXTENSION_POPUP_VIEW)
        } else {
            owner
        };
        // After ESC the page keeps its focus while the editor gets the keys (WV-0062).
        let focus_kept = editor
            .web_focus_kept()
            .filter(|buffer| owner.is_none() && !popup && self.live.contains(buffer));
        {
            let mut gate = self.gate.borrow_mut();
            gate.owner = owner;
            gate.focus_kept = focus_kept;
            gate.kept = if popup {
                editor.web_extension_popup_kept_keys()
            } else {
                editor.web_kept_keys()
            };
        }
        let focus = owner.or(focus_kept);
        if focus != self.owner {
            self.owner = focus;
            self.views.focus(focus);
        }
    }

    /// Hand what the views have reported to the engine. Returns whether there was
    /// anything.
    pub fn pump(&mut self, engine: &mut Engine) -> bool {
        let mut any = false;
        let found = self.found.as_ref().and_then(|found| found.try_recv().ok());
        if let Some(found) = found {
            self.found = None;
            engine.editor_mut().web_extensions_found(
                found
                    .into_iter()
                    .map(|found| WebExtensionFound {
                        id: found.bundle_id,
                        path: found.path,
                        name: found.name,
                        app: found.app,
                        version: found.version,
                        signature: found.signature,
                    })
                    .collect(),
            );
            any = true;
        }
        if let Some(note) = self.cookies.as_mut().and_then(|c| c.poll(&mut self.views)) {
            engine.editor_mut().set_message(note);
            any = true;
        }
        // Whether the profiles' site data is kept, for the site data listing (WV-0059).
        if let Some(cookies) = self.cookies.as_ref() {
            for profile in crate::cookies::SITE_DATA_PROFILES {
                let kept = cookies.keeps_site_data(profile);
                if engine.editor().web_site_data_kept(profile) != kept {
                    engine.editor_mut().set_web_site_data_kept(profile, kept);
                }
            }
        }
        // The earlier copies `web-restore-site-data` offers (WV-0071).
        if let Some(backups) = self
            .cookies
            .as_mut()
            .and_then(Cookies::take_site_data_backups)
        {
            for (profile, backups) in backups {
                engine
                    .editor_mut()
                    .set_web_site_data_backups(&profile, backups);
            }
        }
        if let Some(seal) = self.cookies.as_mut().and_then(Cookies::take_seal) {
            engine.editor_mut().set_web_file_seal(seal);
            any = true;
        }
        let events = self.views.take_events();
        any |= !events.is_empty();
        // The views of windows pages opened, by the ids they had before they got pages.
        let mut adopted: std::collections::HashMap<ViewId, ViewId> =
            std::collections::HashMap::new();
        for mut event in events {
            if let Some(view) = event.view_mut() {
                if let Some(page) = adopted.get(view) {
                    *view = *page;
                }
            }
            if self.trace {
                match &event {
                    Event::Message { view, body } => {
                        let start: String = body.chars().take(100).collect();
                        crate::trace!("web {view}: message of {} bytes: {start}", body.len());
                    }
                    other => crate::trace!("web: {other:?}"),
                }
            }
            match event {
                Event::Policy {
                    view,
                    request,
                    url,
                    main_frame,
                    new_window,
                    new_buffer,
                    method,
                } => {
                    // Without the local network guard only local pages load, whoever starts
                    // the navigation (spec/web/browser.md#R164): refused here, before the
                    // core is asked, as `WebViews::load` refuses.
                    if let Some(message) = self.views.refused_without_guard(&url) {
                        self.views.decide(request, false);
                        if main_frame {
                            engine.web_event(
                                view,
                                WebEvent::Failed {
                                    url: Some(url),
                                    message,
                                    code: None,
                                },
                            );
                        }
                        continue;
                    }
                    // A link clicked with Command opens in a page buffer of its own; the
                    // page stays where it is.
                    if let Some(new_buffer) = new_buffer {
                        engine.web_link_in_new_buffer(view, &url, new_buffer.show);
                        self.views.decide(request, false);
                        continue;
                    }
                    let allow =
                        engine.web_navigation_method(view, &url, main_frame, new_window, &method);
                    // The page a view is about to show decides whether the view has the
                    // blocker's rule lists: not on a site the blocker is off for.
                    if allow && main_frame {
                        self.views.set_blocking(view, engine.blocker_applies(&url));
                    }
                    self.views.decide(request, allow);
                }
                Event::State { view, phase, state } => engine.web_event(
                    view,
                    WebEvent::State {
                        phase: match phase {
                            Phase::Started => WebPhase::Started,
                            Phase::Committed => WebPhase::Committed,
                            Phase::Finished => WebPhase::Finished,
                            Phase::Changed => WebPhase::Changed,
                        },
                        url: state.url,
                        title: state.title,
                        loading: state.loading,
                        history: state.history,
                        index: state.index,
                    },
                ),
                Event::Failed {
                    view,
                    url,
                    message,
                    code,
                } => {
                    engine.web_event(view, WebEvent::Failed { url, message, code });
                }
                Event::Message { view, body } => {
                    if self.keep_messages {
                        self.notes.push(Note::Message {
                            buffer: view,
                            body: body.clone(),
                        });
                    }
                    // A page that changes its URL without loading tells the script, not
                    // the navigation delegate: ask the view where it is now.
                    if body.starts_with("(meta ") {
                        self.views.refresh(view);
                    }
                    engine.web_event(view, WebEvent::Message(body));
                }
                Event::Found { view, found } => engine.web_event(view, WebEvent::Found(found)),
                Event::Snapshot { path, error, .. } => {
                    self.notes.push(Note::Snapshot { path, error });
                }
                Event::Terminated { view } => engine.web_event(view, WebEvent::Terminated),
                Event::Progress { view, per_mille } => {
                    let seen = self.progress.entry(view).or_default();
                    *seen = (seen.0 + 1, seen.1.max(per_mille));
                    engine.web_event(view, WebEvent::Progress(per_mille));
                }
                // Nothing for the editor: the views are placed again after this.
                Event::Fullscreen { .. } => {}
                Event::Security {
                    view,
                    only_secure,
                    certificates,
                } => engine.web_event(
                    view,
                    WebEvent::Security {
                        only_secure,
                        certificates,
                    },
                ),
                Event::UntrustedCertificate {
                    view,
                    host,
                    fingerprint,
                    subject,
                } => engine.web_event(
                    view,
                    WebEvent::UntrustedCertificate {
                        host,
                        fingerprint,
                        subject,
                    },
                ),
                Event::RuleList { id, result, took } => engine.web_rule_list_event(
                    &id,
                    match result {
                        Ok(cached) => RuleListEvent::Ready { cached, took },
                        Err(message) => RuleListEvent::Failed { message },
                    },
                ),
                Event::Ask {
                    view,
                    request,
                    origin,
                    main_frame,
                    question,
                } => {
                    // The question is asked in edom's window, which the page covers.
                    self.views.leave_fullscreen(view);
                    let question = match question {
                        Question::Media { camera, microphone } => {
                            WebQuestion::Media { camera, microphone }
                        }
                        Question::Motion => WebQuestion::Motion,
                        Question::Alert(text) => WebQuestion::Alert(text),
                        Question::Confirm(text) => WebQuestion::Confirm(text),
                        Question::Prompt { text, default } => WebQuestion::Prompt { text, default },
                        Question::Files {
                            multiple,
                            directories,
                        } => WebQuestion::Files {
                            multiple,
                            directories,
                        },
                    };
                    engine
                        .editor_mut()
                        .web_question(view, request, &origin, main_frame, question);
                }
                Event::Popup { opener, view, url } => {
                    match engine.editor_mut().web_popup(opener, &url) {
                        Some(buffer) => {
                            self.views.adopt(view, buffer);
                            self.live.insert(buffer);
                            adopted.insert(view, buffer);
                        }
                        None => self.views.destroy(view),
                    }
                }
                Event::Closed { view } => engine.web_event(view, WebEvent::Closed),
                Event::Downloaded {
                    view,
                    url,
                    path,
                    mime,
                    name,
                    page,
                } => engine.web_event(
                    view,
                    WebEvent::Downloaded(petra::edom_core::WebDownload {
                        url,
                        path,
                        content_type: mime,
                        name,
                        page,
                    }),
                ),
                Event::DownloadFailed { view, url, message } => {
                    engine.web_event(view, WebEvent::DownloadFailed { url, message });
                }
                Event::Pdf { view, event } => Self::pdf_event(engine, view, event),
                // A page went to a PDF, which was downloaded for a PDF buffer (WV-0054).
                Event::PdfDownloaded { view, url, path } => {
                    if self.trace {
                        crate::trace!("web {view}: PDF {url} in {}", path.display());
                    }
                    if engine
                        .editor_mut()
                        .pdf_arrived(view, &url, path.clone())
                        .is_none()
                    {
                        self.remove_download(&path);
                    }
                }
                Event::Share { request, end } => {
                    use petra::edom_core::ShareOutcome;
                    self.staging.ended(request, std::time::Instant::now());
                    engine.share_finished(
                        request,
                        match end {
                            edom_webview::ShareEnd::Shared { service } => {
                                ShareOutcome::Shared { service }
                            }
                            edom_webview::ShareEnd::Failed(error) => ShareOutcome::Failed(error),
                            edom_webview::ShareEnd::Cancelled => ShareOutcome::Cancelled,
                        },
                    );
                }
                // A view is named by its page's buffer.
                Event::PdfDownloadFailed { view, url, message } => engine
                    .editor_mut()
                    .web_pdf_download_failed(view, &url, &message),
                // A mouse's side button over a page: its history, back or forward.
                Event::Navigate { view, forward } => {
                    engine.page_history_go(view, if forward { 1 } else { -1 });
                }
                // A click on a page or a PDF in a window that is not the selected one
                // selects that window; the click goes on to the view (WV-0061).
                Event::Pressed { view } => {
                    if engine.native_view_clicked(view) && self.trace {
                        crate::trace!("web {view}: clicked, its window selected");
                    }
                }
                Event::ExtensionOpened { id, result } => {
                    engine
                        .editor_mut()
                        .web_extension_event(WebExtensionEvent::Opened {
                            id,
                            result: result.map(|info| WebExtensionManifest {
                                name: info.name,
                                version: info.version,
                                permissions: info.permissions,
                                patterns: info.patterns,
                                action: info.action,
                                errors: info.errors,
                                fresh_id: info.fresh_id,
                            }),
                        })
                }
                Event::ExtensionStarted {
                    id,
                    profile,
                    result,
                } => engine
                    .editor_mut()
                    .web_extension_event(WebExtensionEvent::Started {
                        id,
                        profile,
                        result,
                    }),
                Event::ExtensionOpenTab {
                    request,
                    id,
                    profile,
                    url,
                    active,
                } => engine
                    .editor_mut()
                    .web_extension_event(WebExtensionEvent::OpenTab {
                        request,
                        id,
                        profile,
                        url,
                        active,
                    }),
                Event::ExtensionTab { view, action } => {
                    engine
                        .editor_mut()
                        .web_extension_event(WebExtensionEvent::Tab {
                            buffer: view,
                            action: match action {
                                TabAction::Activate => WebExtensionTabAction::Activate,
                                TabAction::Close => WebExtensionTabAction::Close,
                                TabAction::Load { id, url } => {
                                    WebExtensionTabAction::Load { id, url }
                                }
                            },
                        });
                }
                Event::ExtensionAsk {
                    request,
                    id,
                    profile,
                    view,
                    question,
                } => engine
                    .editor_mut()
                    .web_extension_event(WebExtensionEvent::Ask {
                        request,
                        id,
                        profile,
                        buffer: view,
                        question: match question {
                            ExtensionQuestion::Permissions(names) => {
                                WebExtensionQuestion::Permissions(names)
                            }
                            ExtensionQuestion::Urls(urls) => WebExtensionQuestion::Urls(urls),
                            ExtensionQuestion::Patterns(patterns) => {
                                WebExtensionQuestion::Patterns(patterns)
                            }
                        },
                    }),
                Event::ExtensionBadge { id, profile, text } => engine
                    .editor_mut()
                    .web_extension_event(WebExtensionEvent::Badge { id, profile, text }),
                Event::ExtensionPopupWanted { id, profile } => engine
                    .editor_mut()
                    .web_extension_event(WebExtensionEvent::PopupWanted { id, profile }),
                Event::ExtensionPopupClosed => engine
                    .editor_mut()
                    .web_extension_event(WebExtensionEvent::PopupClosed),
                Event::ProfileReady { profile } => {
                    if let Some(cookies) = self.cookies.as_mut() {
                        cookies.profile_ready(&profile);
                    }
                }
                other => self.cookie_event(engine, other),
            }
        }
        any
    }

    /// How many progress reports the view of `buffer` made, and the largest, in
    /// thousandths. For test scripts.
    pub fn progress_seen(&self, buffer: BufferId) -> (u32, u16) {
        self.progress.get(&buffer).copied().unwrap_or_default()
    }

    // ----- Safari web extensions (WV-0035 to WV-0040) ---------------------------------------

    /// Host Safari web extensions: every page view from now on is a tab of its profile's
    /// extension controller, and the applications in `options.dirs` are searched for
    /// extensions on a thread of their own; `wake` is called from it when it is done, and
    /// the caller then calls [`WebHost::pump`]. With `options.persistent`, the `default`
    /// profile's extensions keep their storage on disk. Call it before the first page is
    /// opened. Does nothing where WebKit has no extensions, or with no directories.
    pub fn start_extensions(
        &mut self,
        engine: &mut Engine,
        options: &crate::app::WebExtensionOptions,
        wake: impl Fn() + Send + 'static,
    ) {
        if options.dirs.is_empty() || !edom_webview::extensions_supported() {
            return;
        }
        let persistent = options
            .persistent
            .then_some((petra::edom_core::DEFAULT_PROFILE, EXTENSION_STORAGE_ID));
        self.views
            .enable_extensions(persistent, &[petra::edom_core::PRIVATE_PROFILE]);
        engine.editor_mut().set_web_extension_host(true);
        let (send, found) = std::sync::mpsc::channel();
        let (dirs, ad_hoc) = (options.dirs.clone(), options.allow_ad_hoc);
        let spawned = std::thread::Builder::new()
            .name("edom-web-extensions".to_owned())
            .spawn(move || {
                let _ = send.send(edom_webview::find_web_extensions(&dirs, ad_hoc));
                wake();
            });
        if spawned.is_ok() {
            self.found = Some(found);
        }
    }

    fn extension_command(&mut self, engine: &mut Engine, command: WebExtensionCommand) {
        match command {
            WebExtensionCommand::Open { id, path } => self.views.open_extension(&id, &path),
            WebExtensionCommand::Start {
                id,
                profile,
                grants,
            } => self.views.start_extension(
                &id,
                &profile,
                &ExtensionGrants {
                    unique_id: grants.unique_id,
                    granted_permissions: grants.granted_permissions,
                    denied_permissions: grants.denied_permissions,
                    granted_patterns: grants.granted_patterns,
                    denied_patterns: grants.denied_patterns,
                },
            ),
            WebExtensionCommand::Stop { id, profile } => {
                self.views.stop_extension(&id, profile.as_deref());
            }
            WebExtensionCommand::TabOpened { request, buffer } => {
                self.views.complete_tab_request(request, buffer);
            }
            WebExtensionCommand::Answer { request, allowed } => {
                self.views.answer_extension(request, &allowed);
            }
            WebExtensionCommand::Activate { buffer } => self.views.activate_tab(buffer),
            WebExtensionCommand::TabChanged {
                buffer,
                url,
                title,
                loading,
            } => self.views.tab_changed(buffer, url, title, loading),
            WebExtensionCommand::ShowPopup { id, buffer } => {
                if let Err(why) = self.views.show_extension_popup(&id, buffer) {
                    let editor = engine.editor_mut();
                    editor.web_extension_event(WebExtensionEvent::PopupClosed);
                    editor.set_message(format!("No popup: {why}"));
                }
            }
            WebExtensionCommand::ClosePopup => self.views.close_extension_popup(),
        }
    }

    /// The extension popup shown, as a line: its extension, its page, its frame in
    /// physical pixels and whether it has the keyboard; `none`. For test scripts.
    pub fn popup_line(&self) -> String {
        match self.views.extension_popup() {
            Some((id, url, frame, keys)) => format!(
                "{id} url {} frame {} keys {keys}",
                url.unwrap_or_default(),
                frame
                    .map(|n| format!("{}", (n * self.scale).round()))
                    .join(" ")
            ),
            None => "none".to_owned(),
        }
    }

    // ----- profiles and their cookies (WV-0024, WV-0025) ------------------------------------

    /// Start keeping the profiles' cookies as `data` says. `wake` is called from another
    /// thread when the jars are open; the caller then calls [`WebHost::pump`].
    pub fn start_cookies(&mut self, data: &WebData, wake: impl Fn() + Send + 'static) {
        self.cookies = Some(Cookies::start(data, &mut self.views, wake));
    }

    /// Whether the key is being read: the files it seals (SEC-0066) wait for it.
    pub fn cookies_waiting(&self) -> bool {
        self.cookies.as_ref().is_some_and(Cookies::seals)
    }

    fn cookie_event(&mut self, engine: &mut Engine, event: Event) {
        let editor = engine.editor_mut();
        match event {
            Event::CookiesChanged { profile } => {
                if let Some(cookies) = self.cookies.as_mut() {
                    cookies.changed(&profile, editor);
                }
            }
            Event::Cookies { profile, cookies } => {
                if let Some(keeper) = self.cookies.as_mut() {
                    keeper.arrived(&profile, cookies, editor);
                }
            }
            Event::SiteData { profile, sites } => editor.web_site_data(
                &profile,
                sites
                    .into_iter()
                    .map(|site| petra::edom_core::WebSiteData {
                        site: site.site,
                        kinds: site.kinds,
                    })
                    .collect(),
            ),
            Event::SiteDataCleared { profile, sites } => {
                editor.web_site_data_cleared(&profile, &sites);
                if let Some(cookies) = self.cookies.as_mut() {
                    cookies.save_soon(&profile, editor);
                }
            }
            _ => {}
        }
    }

    /// When [`WebHost::tick`] next has something to do.
    pub fn deadline(&self) -> Option<std::time::Instant> {
        let cookies = self.cookies.as_ref().and_then(Cookies::deadline);
        match (cookies, self.staging.deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Save the cookies that changed a moment ago.
    pub fn tick(&mut self, now: std::time::Instant) {
        self.staging.tick(now);
        if let Some(cookies) = self.cookies.as_mut() {
            cookies.tick(now, &mut self.views);
        }
    }

    /// Whether the application may quit: the saved profiles' cookies are written (or
    /// took too long). Called again while it says no.
    pub fn ready_to_quit(&mut self, engine: &Engine) -> bool {
        match self.cookies.as_mut() {
            Some(cookies) => cookies.ready_to_quit(&mut self.views, engine.editor()),
            None => true,
        }
    }

    /// The WebKit settings of the view of `buffer` (P-05), read back, as a line. For test
    /// scripts.
    pub fn settings_line(&self, buffer: BufferId) -> String {
        match self.views.settings(buffer) {
            Some(settings) => format!(
                "fraud_warnings {} inspectable {} scripts_open_windows {}",
                settings.fraud_warnings, settings.inspectable, settings.scripts_open_windows
            ),
            None => "no view".to_owned(),
        }
    }

    /// Every protection of the view of `buffer` that WebKit's public interface reports,
    /// read back from the view, its configuration and its store, as a line
    /// (spec/web/browser-security.md#R1, R25). For test scripts.
    pub fn protections_line(&self, buffer: BufferId) -> String {
        match self.views.settings(buffer) {
            Some(s) => format!(
                "fraud_warnings {} upgrade_known_hosts {} element_fullscreen {} lockdown {} \
                 persistent_store {} cookies_allowed {}",
                s.fraud_warnings,
                s.upgrade_known_hosts,
                s.element_fullscreen,
                s.lockdown,
                s.persistent_store,
                match s.cookies_allowed {
                    Some(allowed) => allowed.to_string(),
                    None => "unknown".to_owned(),
                },
            ),
            None => "no view".to_owned(),
        }
    }

    /// The profile of the view of `buffer`, as the view was made.
    pub fn profile(&self, buffer: BufferId) -> Option<&str> {
        self.views.profile_of(buffer)
    }

    /// What test scripts wait for, since the last call.
    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    /// The page whose web view has the keyboard, as AppKit sees it.
    pub fn focused(&self) -> Option<BufferId> {
        self.views.focused()
    }

    pub fn is_key_window(&self) -> bool {
        self.views.is_key_window()
    }

    /// Whether a key typed now goes to the editor: no page has the keyboard (the key
    /// monitor's gate), though one may keep the system's focus after ESC (WV-0062).
    pub fn keys_to_editor(&self) -> bool {
        self.gate.borrow().owner.is_none()
    }

    /// What the script's messages have cost the main thread, as a line for a report.
    pub fn message_cost(&self) -> String {
        let cost = self.views.message_cost();
        format!(
            "messages {} bytes {} largest_bytes {} copy_total_us {} copy_max_us {}",
            cost.messages,
            cost.bytes,
            cost.largest,
            cost.total.as_micros(),
            cost.longest.as_micros()
        )
    }

    /// Let pages be shown in the OS window of `frame` (WIN-0018).
    pub fn add_frame(&mut self, frame: FrameId, window: &winit::window::Window) {
        if !self.views.add_window(frame, window) {
            crate::say!("edom-shell: frame {frame}: no window for web views");
        }
    }

    /// The OS window of `frame` is closing.
    pub fn forget_frame(&mut self, frame: FrameId) {
        self.views.remove_window(frame);
    }

    /// The window server's number for the window.
    pub fn window_number(&self) -> i64 {
        self.views.window_number()
    }

    /// How many shares are under way, as AppKit's delegates see them, and the files
    /// staged for them, as a line. For test scripts.
    pub fn shares_line(&self) -> String {
        let mut line = format!("open {}", self.views.shares_open());
        for dir in self.staging.staged() {
            let files: Vec<String> = std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            line.push_str(&format!(" staged {}", files.join(",")));
        }
        line
    }

    /// How many web views there are, and how many of them are shown.
    pub fn counts(&self) -> (usize, usize) {
        self.views.counts()
    }

    /// Where the shown part of the web view of `buffer` is, in physical pixels of the
    /// frame as the engine's rectangles are (x, y, width, height), the size of the view
    /// itself, and whether it is shown. For test scripts.
    pub fn view_frame(&self, buffer: BufferId) -> Option<([f64; 4], [f64; 2], bool)> {
        let (rect, size, shown) = self.views.frame(buffer)?;
        Some((
            rect.map(|n| n * self.scale),
            size.map(|n| n * self.scale),
            shown,
        ))
    }

    /// Post a real click at (`x`, `y`) points from the corner of the page of `buffer`,
    /// with Command held if `command`.
    pub fn post_click(&mut self, buffer: BufferId, x: f64, y: f64, command: bool) {
        self.views.post_click(buffer, x, y, command);
    }

    /// Post one event of a trackpad scroll over the middle of the page of `buffer`.
    pub fn post_scroll(&mut self, buffer: BufferId, dx: i32, dy: i32, phase: u8) {
        self.views.post_scroll(buffer, 200.0, 200.0, dx, dy, phase);
    }

    /// Ask for a picture of the page of `buffer` in the file `path` (PNG).
    pub fn snapshot(&mut self, buffer: BufferId, path: &std::path::Path) {
        self.views.snapshot(buffer, path);
    }

    /// Evaluate `script` in the page of `buffer`.
    pub fn eval(&mut self, buffer: BufferId, script: &str) {
        self.views.eval(buffer, script);
    }

    /// Show `html` in the view of `buffer` as the document at `base` (test scripts).
    pub fn load_html(&mut self, buffer: BufferId, html: &str, base: &str) {
        self.views.load_html(buffer, html, base);
    }

    /// Post a real key press for `chord` to the window, through AppKit. Returns false for
    /// a chord that has no key on a US keyboard.
    pub fn post_key(&mut self, chord: KeyChord) -> bool {
        match appkit_key(chord) {
            Some(key) => {
                self.views.post_key(&key);
                true
            }
            None => false,
        }
    }

    /// Keep the compiled rule lists of the blocker in `dir`, not in WebKit's store for
    /// the application. Before the engine's first commands are obeyed.
    pub fn set_rule_store(&mut self, dir: Option<&std::path::Path>) {
        self.views.set_rule_store(dir);
    }

    /// Compile rule lists in processes of their own: this program, run with
    /// [`COMPILE_RULE_LIST`]. `wake` is called from another thread when one has ended;
    /// the caller then calls [`WebHost::pump`].
    pub fn set_rule_compiler(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        if let Ok(program) = std::env::current_exe() {
            self.views
                .set_rule_compiler(program, vec![COMPILE_RULE_LIST.to_owned()], wake);
        }
    }

    /// Whether the view of `buffer` has the blocker's rule lists, and how many lists are
    /// in force.
    pub fn blocking(&self, buffer: BufferId) -> (bool, usize) {
        self.views.blocking(buffer)
    }
}

/// The UUID under which WebKit keeps the storage of the `default` profile's extensions
/// (`WKWebExtensionControllerConfiguration configurationWithIdentifier:`), the same in
/// every run (WV-0037).
pub const EXTENSION_STORAGE_ID: &str = "5E1D0A7B-3C2F-4B8E-9A61-0ED0E0D0E0D1";

/// The file in the web directory that keeps the enabled web extensions and the answers
/// about them (WV-0036).
pub const EXTENSIONS_FILE: &str = "extensions";

/// The file in the web directory that keeps the permissions granted for good (P-01).
pub const PERMISSIONS_FILE: &str = "permissions";

/// The file in the web directory that keeps the hosts seen over https, per profile
/// (SEC-0054).
pub const HTTPS_HOSTS_FILE: &str = "https-hosts";

/// Make the web directory `dir` (`0700`) if it is not there. Returns whether it is.
pub fn web_dir_ready(dir: &std::path::Path) -> bool {
    edom_webview::jar::private_dir(dir).is_ok()
}

/// The first argument of the shell when it is run to compile one rule list and exit
/// ([`WebHost::set_rule_compiler`]). Not for use by hand.
pub const COMPILE_RULE_LIST: &str = "--compile-rule-list";

/// What the shell does when its first argument is [`COMPILE_RULE_LIST`]: compile the
/// rule-list JSON on standard input into the store in the directory named by the next
/// argument (`-` for WebKit's default store) under the identifier that follows. WebKit
/// parses a list on the main thread of the process that asks, for hundreds of
/// milliseconds for a long list; in a process of its own that holds up nobody.
pub fn compile_rule_list(mut args: impl Iterator<Item = String>) -> std::process::ExitCode {
    use std::io::Read;
    let (Some(dir), Some(id)) = (args.next(), args.next()) else {
        crate::say!("{COMPILE_RULE_LIST} needs a directory and an identifier");
        return std::process::ExitCode::from(2);
    };
    let mut json = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut json) {
        crate::say!("cannot read the rules: {error}");
        return std::process::ExitCode::FAILURE;
    }
    let dir = (dir != "-").then(|| PathBuf::from(dir));
    match edom_webview::compile_rule_list(dir.as_deref(), &id, &json) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(reason) => {
            crate::say!("{reason}");
            std::process::ExitCode::FAILURE
        }
    }
}
