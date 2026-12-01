//! What pages ask of the owner (P-01, `docs/design/decisions/webview.md` WV-0030): the camera,
//! the microphone and the device's motion, `alert`, `confirm` and `prompt`, and files to
//! upload.
//!
//! The host's web view hands each question to [`Editor::web_question`] with a request
//! number and keeps WebKit's completion handler; the answer goes back as
//! [`WebCommand::Answer`]. The page waits for it, nothing else does: a question is asked in
//! the minibuffer when no other prompt is open, questions that arrive meanwhile wait in
//! turn, and a prompt that is left without an answer (`C-g`, `ESC`) refuses.
//!
//! **Deny by default.** A permission is granted only by a `y` (this once) or an `always`
//! (this site, in this profile, from now on). What `always` grants is kept per profile and
//! origin in the file [`Editor::set_web_permissions_file`] names (`0600`, in the web
//! directory, which is `0700`), except in the `private` profile, whose grants last for the
//! run. `web-permissions` lists them and `web-revoke-permission` takes one back.
//! Geolocation and notifications are never asked about: WebKit asks an application's
//! delegate about neither through a public interface, and refuses both without one.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::files::PathCompletion;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::web_profile::PRIVATE_PROFILE;

use super::{seal, WebCommand};

/// What a page asks of the owner ([`Editor::web_question`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebQuestion {
    /// The camera, the microphone or both (`getUserMedia`).
    Media { camera: bool, microphone: bool },
    /// The device's orientation and motion.
    Motion,
    /// `alert(text)`: answered with [`WebAnswer::Done`].
    Alert(String),
    /// `confirm(text)`: answered with [`WebAnswer::Yes`].
    Confirm(String),
    /// `prompt(text, default)`: answered with [`WebAnswer::Text`].
    Prompt { text: String, default: String },
    /// An `<input type=file>` wants files: answered with [`WebAnswer::Files`], one file.
    Files { multiple: bool, directories: bool },
}

/// The answer to a [`WebQuestion`] ([`WebCommand::Answer`]). `None` in its place refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebAnswer {
    /// A permission granted or not; `confirm`'s OK or Cancel.
    Yes(bool),
    /// The alert was seen.
    Done,
    /// What was typed at a `prompt`.
    Text(Option<String>),
    /// The files chosen.
    Files(Vec<PathBuf>),
}

/// What a page may use once granted.
const KINDS: [&str; 3] = ["camera", "microphone", "motion"];

/// The first line of the permissions file.
const MAGIC: &str = "edom-permissions 1";
/// What the permissions file holds, for the echo area.
const PERMISSIONS_WHAT: &str = "permissions granted to sites";

/// At most this much of what a page says is shown in a prompt.
const MAX_SHOWN: usize = 300;

/// A question waiting to be asked, or being asked.
#[derive(Debug, Clone)]
struct Asked {
    buffer: BufferId,
    request: u64,
    origin: String,
    main_frame: bool,
    question: WebQuestion,
    /// The page's document when it asked (the page's serial): a question
    /// is asked only over the document that asked it (spec/web/browser-security.md#R41).
    document: u64,
}

/// The questions of the pages and the permissions granted for good.
#[derive(Debug, Default)]
pub(crate) struct WebAsks {
    queue: VecDeque<Asked>,
    /// The question the minibuffer asks now, and the serial of its prompt.
    asking: Option<(Asked, u64)>,
    /// (profile, origin, kind) granted with `always`.
    granted: BTreeSet<(String, String, String)>,
    /// Where the grants of every profile but `private` are kept.
    file: Option<PathBuf>,
    /// When each page asked lately ([`WEB_QUESTIONS_PER_WINDOW`]).
    recent: std::collections::HashMap<BufferId, VecDeque<std::time::Instant>>,
    /// When a page's question refused at once was last said (R151).
    said: std::collections::HashMap<BufferId, std::time::Instant>,
}

impl WebAsks {
    // See spec/web/browser#R153.
    /// The page of `buffer` is gone: what is kept for it goes, and the requests of its
    /// questions still queued are handed back, to be refused now.
    pub(crate) fn forget(&mut self, buffer: BufferId) -> Vec<u64> {
        self.recent.remove(&buffer);
        self.said.remove(&buffer);
        let mut refused = Vec::new();
        self.queue.retain(|asked| {
            let keep = asked.buffer != buffer;
            if !keep {
                refused.push(asked.request);
            }
            keep
        });
        refused
    }
}

/// A page waits with at most this many questions queued; one more is refused (SEC-0100).
pub const WEB_QUESTIONS_QUEUED: usize = 3;

/// A page asks at most this many questions in [`WEB_QUESTIONS_WINDOW`]; more are refused
/// without asking, so that a page cannot hold the minibuffer with dialogs (SEC-0100).
pub const WEB_QUESTIONS_PER_WINDOW: usize = 5;
pub const WEB_QUESTIONS_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

impl WebQuestion {
    /// The permissions it asks for, if it asks for some.
    fn kinds(&self) -> Option<Vec<&'static str>> {
        match self {
            WebQuestion::Media { camera, microphone } => Some(
                [(*camera, "camera"), (*microphone, "microphone")]
                    .into_iter()
                    .filter_map(|(asked, kind)| asked.then_some(kind))
                    .collect(),
            ),
            WebQuestion::Motion => Some(vec!["motion"]),
            _ => None,
        }
    }
}

/// `kinds` in words: "the camera and the microphone".
fn described(kinds: &[&str]) -> String {
    let words: Vec<&str> = kinds
        .iter()
        .map(|kind| match *kind {
            "camera" => "the camera",
            "microphone" => "the microphone",
            _ => "the device's motion",
        })
        .collect();
    words.join(" and ")
}

/// An origin as the owner reads it: the host, and the port if there is one; `http://`
/// stays in front, since it says the page is not secure.
/// Whether `origin`, as the host gives a frame's (`scheme://host[:port]`), names no host:
/// an opaque origin (`://`, `null`, a sandboxed or `data:` frame's).
fn has_no_origin(origin: &str) -> bool {
    match origin.split_once("://") {
        Some((_, host)) => host.is_empty() || host.starts_with(':'),
        None => true,
    }
}

pub(crate) fn shown_origin(origin: &str) -> String {
    match origin.strip_prefix("https://") {
        Some(rest) => rest.to_owned(),
        None => origin.to_owned(),
    }
}

/// The most characters of a page's `prompt` default the input starts with (R150).
const PROMPT_DEFAULT_MAX: usize = 4096;

/// A `prompt`'s default as the input it starts with: no format characters, control
/// characters and line breaks as spaces, at most [`PROMPT_DEFAULT_MAX`] characters.
fn prompt_default(default: &str) -> String {
    default
        .chars()
        .filter(|c| !crate::unicode::hides_text(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(PROMPT_DEFAULT_MAX)
        .collect()
}

/// What a page says, made fit for one line of the minibuffer: format characters go,
/// control characters and line breaks become spaces, runs of white space one, and it is
/// cut short.
fn one_line(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    // See spec/web/browser#R150.
    for c in text.chars().filter(|c| !crate::unicode::hides_text(*c)) {
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        if out.chars().count() >= MAX_SHOWN {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

fn parse_grants(text: &str) -> BTreeSet<(String, String, String)> {
    let mut lines = text.lines();
    if lines.next() != Some(MAGIC) {
        return BTreeSet::new();
    }
    lines
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (Some("allow"), Some(profile), Some(origin), Some(kind), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return None;
            };
            KINDS
                .contains(&kind)
                .then(|| (profile.to_owned(), origin.to_owned(), kind.to_owned()))
        })
        .collect()
}

impl Editor {
    /// Keep the permissions granted with `always` in `file`, and read those kept there.
    /// `None` keeps them for the run only (scripted runs, `--web-ephemeral`).
    pub fn set_web_permissions_file(&mut self, file: Option<PathBuf>) {
        let granted = file
            .as_ref()
            .and_then(|file| self.read_sealed(file, seal::PERMISSIONS, 1 << 20, PERMISSIONS_WHAT))
            .map(|text| parse_grants(&text))
            .unwrap_or_default();
        let asks = &mut self.browser.web.asks;
        asks.granted
            .retain(|(profile, _, _)| profile == PRIVATE_PROFILE);
        asks.granted.extend(granted);
        asks.file = file;
    }

    /// The seal came (SEC-0066): read the file, keep what was granted meanwhile as well,
    /// and write both.
    pub(super) fn web_permissions_file_unsealed(&mut self) {
        let Some(file) = self.browser.web.asks.file.clone() else {
            return;
        };
        let granted = self
            .read_sealed(&file, seal::PERMISSIONS, 1 << 20, PERMISSIONS_WHAT)
            .map(|text| parse_grants(&text))
            .unwrap_or_default();
        let meanwhile = self
            .browser
            .web
            .asks
            .granted
            .iter()
            .any(|(profile, _, _)| profile != PRIVATE_PROFILE);
        self.browser.web.asks.granted.extend(granted);
        if meanwhile {
            self.save_web_permissions();
        }
    }

    /// The permissions granted for good, as (profile, origin, kind): `camera`,
    /// `microphone` or `motion`.
    pub fn web_permissions(&self) -> Vec<(String, String, String)> {
        self.browser.web.asks.granted.iter().cloned().collect()
    }

    /// The question being asked in the minibuffer, and those waiting: how many.
    pub fn web_questions(&self) -> usize {
        let asks = &self.browser.web.asks;
        asks.queue.len() + usize::from(asks.asking.is_some())
    }

    fn save_web_permissions(&mut self) {
        let Some(file) = self.browser.web.asks.file.clone() else {
            return;
        };
        let mut text = format!("{MAGIC}\n");
        for (profile, origin, kind) in &self.browser.web.asks.granted {
            if profile != PRIVATE_PROFILE {
                text.push_str(&format!("allow\t{profile}\t{origin}\t{kind}\n"));
            }
        }
        if let Err(error) = self.write_sealed(&file, seal::PERMISSIONS, &text) {
            self.set_message(format!("The permissions were not saved: {error}"));
        }
    }

    /// A page of `buffer` asks `question`, from a frame of `origin`. The host waits for
    /// [`WebCommand::Answer`] with `request`. Returns at once.
    pub fn web_question(
        &mut self,
        buffer: BufferId,
        request: u64,
        origin: &str,
        main_frame: bool,
        question: WebQuestion,
    ) {
        // What it says of a private page stays out of *Messages* (spec/web/browser.md#R186).
        self.for_page(buffer, |ed| {
            ed.web_question_of(buffer, request, origin, main_frame, question);
        });
    }

    fn web_question_of(
        &mut self,
        buffer: BufferId,
        request: u64,
        origin: &str,
        main_frame: bool,
        question: WebQuestion,
    ) {
        if !self.is_web_page(buffer) {
            self.web_answer(request, None);
            return;
        }
        // A frame with no origin of its own is named by its page (R18), and gets no
        // permission: there is no site to ask for or keep one for (R70).
        let named;
        let origin = if has_no_origin(origin) {
            let host = self
                .page_shown_url(buffer)
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| "a page".to_owned());
            named = format!("a frame with no origin in {host}");
            if let Some(kinds) = question.kinds() {
                self.set_message(format!("{named} asked for {}: refused", described(&kinds)));
                self.web_answer(request, None);
                return;
            }
            named.as_str()
        } else {
            origin
        };
        if let Some(kinds) = question.kinds() {
            let profile = self.web_profile(buffer).to_owned();
            let granted = &self.browser.web.asks.granted;
            let all = !kinds.is_empty()
                && kinds.iter().all(|kind| {
                    granted.contains(&(profile.clone(), origin.to_owned(), (*kind).to_owned()))
                });
            // An `always` answers only a question R108 would let be asked: not one of a
            // page no window shows (spec/web/browser.md#R178).
            if all && !self.buffer_windows(buffer).is_empty() {
                self.set_message(format!(
                    "{} uses {} (always allowed; web-revoke-permission takes it back)",
                    shown_origin(origin),
                    described(&kinds)
                ));
                self.web_answer(request, Some(WebAnswer::Yes(true)));
                return;
            }
        }
        let asked = Asked {
            buffer,
            request,
            origin: origin.to_owned(),
            main_frame,
            question,
            document: self.page(buffer).map_or(0, |page| page.serial),
        };
        // A page no window shows asks nothing, and a page asks only so often (SEC-0100):
        // the questions are the owner's minibuffer.
        if let Some(why) = self.web_question_refused_at_once(buffer) {
            // See spec/web/browser#R151.
            // Said once a window: a page asking in a loop does not flood *Messages*.
            let now = (self.monotonic)();
            let said = &mut self.browser.web.asks.said;
            let first = said
                .get(&buffer)
                .is_none_or(|at| now.saturating_duration_since(*at) > WEB_QUESTIONS_WINDOW);
            if first {
                said.insert(buffer, now);
                self.set_message(format!("{} {why}", shown_origin(origin)));
                self.web_refused(&asked);
            } else {
                let answer =
                    matches!(asked.question, WebQuestion::Alert(_)).then_some(WebAnswer::Done);
                self.web_answer(asked.request, answer);
            }
            return;
        }
        // See spec/web/browser-security#R17.
        // Only the selected window's page asks: keys typed into another buffer never
        // answer a page's question.
        if !self.web_page_selected(buffer) {
            self.set_message(format!(
                "{} has a question: select its window to answer",
                shown_origin(origin)
            ));
        }
        self.browser.web.asks.queue.push_back(asked);
        self.web_ask_next();
    }

    /// Why a question of the page of `buffer` is refused without being asked, if it is.
    fn web_question_refused_at_once(&mut self, buffer: BufferId) -> Option<&'static str> {
        if self.buffer_windows(buffer).is_empty() {
            return Some("asked from a page no window shows: refused");
        }
        let queued = self
            .browser
            .web
            .asks
            .queue
            .iter()
            .filter(|a| a.buffer == buffer)
            .count();
        if queued >= WEB_QUESTIONS_QUEUED {
            return Some("asked too many questions at once: refused");
        }
        let now = (self.monotonic)();
        let recent = self.browser.web.asks.recent.entry(buffer).or_default();
        while recent
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > WEB_QUESTIONS_WINDOW)
        {
            recent.pop_front();
        }
        if recent.len() >= WEB_QUESTIONS_PER_WINDOW {
            return Some("asked too many questions: refused for a while");
        }
        recent.push_back(now);
        None
    }

    fn web_answer(&mut self, request: u64, answer: Option<WebAnswer>) {
        self.web_command(WebCommand::Answer { request, answer });
    }

    /// After a command: a question whose prompt was left unanswered is refused, and the
    /// next one is asked if the minibuffer is free.
    pub(crate) fn web_ask_after_command(&mut self) {
        if self.minibuffer.accepted.is_some() {
            // The prompt was answered; its answer runs next.
            return;
        }
        let serial = self.minibuffer().map(|active| active.serial());
        let left = matches!(
            &self.browser.web.asks.asking,
            Some((_, asked)) if serial != Some(*asked)
        );
        if left {
            if let Some((asked, _)) = self.browser.web.asks.asking.take() {
                self.web_refused(&asked);
            }
        }
        // A question asked now is asked because the command selected its window (R42).
        self.web_ask_next_for(true);
        self.web_extension_ask_after_command();
        self.web_downloads_after_command();
    }

    /// Page `buffer`'s main frame committed another document: a question of the old one's
    /// that is open in the minibuffer is closed and refused, so that the owner never
    /// answers it with another site on screen (spec/web/browser-security.md#R98).
    pub(super) fn web_question_document_gone(&mut self, buffer: BufferId) {
        let serial = self.page(buffer).map_or(0, |page| page.serial);
        let open = self.minibuffer().map(|active| active.serial());
        let gone = self
            .browser
            .web
            .asks
            .asking
            .as_ref()
            .is_some_and(|(asked, at)| {
                asked.buffer == buffer && asked.document != serial && Some(*at) == open
            });
        if !gone {
            return;
        }
        let Some((asked, _)) = self.browser.web.asks.asking.take() else {
            return;
        };
        self.abort_prompt();
        self.web_refused(&asked);
        self.set_message(format!(
            "{} asked from a page that has gone: refused",
            shown_origin(&asked.origin)
        ));
        self.web_ask_next();
    }

    fn web_refused(&mut self, asked: &Asked) {
        let origin = shown_origin(&asked.origin);
        let answer = match &asked.question {
            WebQuestion::Alert(_) => Some(WebAnswer::Done),
            question => {
                if let Some(kinds) = question.kinds() {
                    self.set_message(format!("Refused {origin} {}", described(&kinds)));
                }
                None
            }
        };
        self.web_answer(asked.request, answer);
    }

    /// Whether page `buffer` is the buffer of the selected window: the only page whose
    /// questions are asked (spec/web/browser-security.md#R17).
    fn web_page_selected(&self, buffer: BufferId) -> bool {
        self.window_buffer(self.selected_window()) == Some(buffer)
    }

    /// Ask a question that waited for its page's window to be selected, if it is now and
    /// no prompt is open. For a front end that selects a window outside a command (a
    /// click on a page); after a command it is done anyway.
    pub fn web_ask_waiting(&mut self) {
        self.web_ask_next_for(true);
    }

    /// Ask the first waiting question whose page is the selected window's buffer, if no
    /// prompt is open. A question whose page is gone, or that no window shows any more, is
    /// refused; one whose page is shown in another window waits (R17).
    fn web_ask_next(&mut self) {
        self.web_ask_next_for(false);
    }

    /// [`Editor::web_ask_next`]; `selected`: asked because its page's window was just
    /// selected, so that keys typed within the question delay never answer it, an owner's
    /// key included (spec/web/browser-security.md#R42).
    fn web_ask_next_for(&mut self, selected: bool) {
        if self.minibuffer().is_some() || self.browser.web.asks.asking.is_some() {
            return;
        }
        loop {
            let Some(at) = self.browser.web.asks.queue.iter().position(|a| {
                !self.is_web_page(a.buffer)
                    || self.buffer_windows(a.buffer).is_empty()
                    || self.web_page_selected(a.buffer)
            }) else {
                return;
            };
            let Some(asked) = self.browser.web.asks.queue.remove(at) else {
                return;
            };
            if !self.is_web_page(asked.buffer) {
                self.web_answer(asked.request, None);
                continue;
            }
            if self.buffer_windows(asked.buffer).is_empty() {
                self.set_message(format!(
                    "{} asked from a page no window shows: refused",
                    shown_origin(&asked.origin)
                ));
                self.web_refused(&asked);
                continue;
            }
            if self.page(asked.buffer).map_or(0, |page| page.serial) != asked.document {
                self.set_message(format!(
                    "{} asked from a page that has gone: refused",
                    shown_origin(&asked.origin)
                ));
                self.web_refused(&asked);
                continue;
            }
            let prompt = self.web_question_prompt(&asked);
            // The page asked, not the owner: when a key brought its window to the front
            // (`C-x o`, a click, a frame given the keyboard), keys typed within the
            // question delay of its being seen do not answer it (R42).
            let owner_key = self.owner_key;
            self.owner_key = owner_key && !selected;
            let opened = self.prompt(prompt);
            self.owner_key = owner_key;
            match opened {
                Ok(()) => {
                    let serial = self.minibuffer().map_or(0, |active| active.serial());
                    self.browser.web.asks.asking = Some((asked, serial));
                }
                Err(_) => self.web_refused(&asked),
            }
            return;
        }
    }

    /// The prompt that asks `asked`. Its answer is sent at once, and the next question
    /// asked.
    fn web_question_prompt(&self, asked: &Asked) -> Prompt {
        let origin = shown_origin(&asked.origin);
        let frame = if asked.main_frame {
            String::new()
        } else {
            let page = self
                .page(asked.buffer)
                .and_then(|page| page.url.host_str().map(str::to_owned))
                .unwrap_or_default();
            format!(" (a frame in {page})")
        };
        let request = asked.request;
        let answer = move |ed: &mut Editor, answer: Option<WebAnswer>| {
            if ed
                .browser
                .web
                .asks
                .asking
                .as_ref()
                .is_some_and(|(asked, _)| asked.request == request)
            {
                ed.browser.web.asks.asking = None;
            }
            ed.web_answer(request, answer);
            ed.web_ask_next();
            Ok(AfterPrompt::Done)
        };
        match &asked.question {
            WebQuestion::Media { .. } | WebQuestion::Motion => {
                let kinds = asked.question.kinds().unwrap_or_default();
                let what = described(&kinds);
                let profile = self.web_profile(asked.buffer).to_owned();
                let full_origin = asked.origin.clone();
                let page = asked.buffer;
                Prompt::call(
                    format!("{origin}{frame} wants {what}: y / n / always for this site "),
                    // What the answer says of a private page stays out of *Messages* (R186).
                    move |ed, typed| {
                        ed.for_page(page, |ed| {
                            let yes = match typed.trim() {
                                "always" => {
                                    for kind in &kinds {
                                        ed.browser.web.asks.granted.insert((
                                            profile.clone(),
                                            full_origin.clone(),
                                            (*kind).to_owned(),
                                        ));
                                    }
                                    ed.save_web_permissions();
                                    ed.set_message(format!(
                                        "{} may use {what} from now on (in {profile})",
                                        shown_origin(&full_origin)
                                    ));
                                    true
                                }
                                "y" => true,
                                _ => {
                                    ed.set_message(format!(
                                        "Refused {} {what}",
                                        shown_origin(&full_origin)
                                    ));
                                    false
                                }
                            };
                            answer(ed, Some(WebAnswer::Yes(yes)))
                        })
                    },
                )
                .candidates(vec![
                    Candidate::new("n"),
                    Candidate::new("y"),
                    Candidate::new("always"),
                ])
                .require_match(true)
                // Only keys the owner types answer it, after the delay (R152).
                .owner_only()
            }
            WebQuestion::Alert(text) => Prompt::call(
                format!("{origin}{frame} says: {} (RET) ", one_line(text)),
                move |ed, _| answer(ed, Some(WebAnswer::Done)),
            ),
            WebQuestion::Confirm(text) => Prompt::call(
                format!("{origin}{frame} asks: {} (y or n) ", one_line(text)),
                move |ed, typed| answer(ed, Some(WebAnswer::Yes(typed.trim() == "y"))),
            )
            .candidates(vec![Candidate::new("n"), Candidate::new("y")])
            .require_match(true),
            WebQuestion::Prompt { text, default } => Prompt::call(
                format!("{origin}{frame} asks: {} ", one_line(text)),
                move |ed, typed| answer(ed, Some(WebAnswer::Text(Some(typed.to_owned())))),
            )
            // See spec/web/browser#R150.
            .initial_input(prompt_default(default)),
            WebQuestion::Files { directories, .. } => {
                let directories = *directories;
                let buffer = asked.buffer;
                // A folder starts at the page's last folder, or the downloads directory,
                // never at the home directory or a root, and is sent only as typed
                // (spec/web/browser-security.md#R84).
                let dir = if directories {
                    self.browser
                        .web
                        .pages
                        .get(&buffer)
                        .and_then(|web| web.upload_dir.clone())
                        .or_else(|| self.downloads_dir().map(Path::to_path_buf))
                        .unwrap_or_else(|| self.default_directory(buffer))
                } else {
                    self.default_directory(buffer)
                };
                let mut initial = self.abbreviate_path(&dir);
                if !initial.ends_with('/') {
                    initial.push('/');
                }
                let started_as = initial.clone();
                let to = shown_origin(&asked.origin);
                let question = if directories {
                    format!("{origin}{frame} wants a folder, every file in it: ")
                } else {
                    format!("{origin}{frame} wants a file to upload: ")
                };
                Prompt::call(question, move |ed, typed| {
                    ed.for_page(buffer, |ed| {
                        let untouched = typed == started_as;
                        let typed = typed.trim();
                        let path = ed.expand_path(typed, &ed.default_directory(buffer));
                        let kind = ed.broker.files().metadata(&path).map(|found| found.kind);
                        let usable = match kind {
                            Ok(crate::fs::FileKind::File) => true,
                            Ok(crate::fs::FileKind::Dir) => directories,
                            _ => false,
                        };
                        if typed.is_empty() || !usable {
                            ed.set_message(format!(
                                "Nothing uploaded: {} is not a file",
                                ed.abbreviate_path(&path)
                            ));
                            return answer(ed, None);
                        }
                        let folder = matches!(kind, Ok(crate::fs::FileKind::Dir));
                        if folder {
                            let home = ed.broker.files().home_dir();
                            let wide = path.parent().is_none()
                                || home.as_ref().is_some_and(|home| home.starts_with(&path));
                            if untouched || wide {
                                ed.set_message(format!(
                                    "Nothing uploaded: type the folder to send, not {}",
                                    ed.abbreviate_path(&path)
                                ));
                                return answer(ed, None);
                            }
                            let files = count_files(ed, &path);
                            if let Some(web) = ed.browser.web.pages.get_mut(&buffer) {
                                web.upload_dir = path.parent().map(Path::to_path_buf);
                            }
                            ed.set_message(format!(
                                "Uploading the folder {} and everything in it ({files}) to {to}",
                                ed.abbreviate_path(&path),
                            ));
                        } else {
                            ed.set_message(format!(
                                "Uploading {} to {to}",
                                ed.abbreviate_path(&path),
                            ));
                        }
                        answer(ed, Some(WebAnswer::Files(vec![path])))
                    })
                })
                .keep_order()
                // A file prompt as find-file's: paths complete, and the marginalia package
                // annotates them (size, modes, age) for the owner; the page sees none of it.
                // No preview: it would show the files in the page's own window.
                .completion(PathCompletion { dir })
                .initial_input(initial)
                // What is uploaded is the owner's typed choice alone (R152).
                .owner_only()
            }
        }
    }

    /// Take back what `always` granted: one (profile, origin, kind), or everything.
    fn web_revoke(&mut self, which: &str) -> Result<(), WireError> {
        let which = which.trim();
        let asks = &mut self.browser.web.asks;
        if which == "all" {
            let count = asks.granted.len();
            asks.granted.clear();
            self.save_web_permissions();
            self.set_message(format!("Took back {count} permissions"));
            return Ok(());
        }
        let found = asks
            .granted
            .iter()
            .find(|grant| grant_line(grant) == which)
            .cloned()
            .ok_or_else(|| WireError::new(BAD_INPUT, format!("No permission {which:?}")))?;
        asks.granted.remove(&found);
        self.save_web_permissions();
        self.set_message(format!(
            "{} may no longer use {} (in {})",
            shown_origin(&found.1),
            described(&[found.2.as_str()]),
            found.0
        ));
        Ok(())
    }
}

/// The origin of the page `buffer` shows.
/// How many files are in `dir` and below it, as said before a folder is uploaded: at most
/// [`COUNT_FILES_MAX`] are counted, and the rest said as more.
fn count_files(ed: &Editor, dir: &Path) -> String {
    let mut count = 0usize;
    let mut todo = vec![(dir.to_path_buf(), 0usize)];
    while let Some((at, depth)) = todo.pop() {
        let Ok(entries) = ed.broker.files().list(&at, COUNT_FILES_MAX) else {
            continue;
        };
        for entry in entries {
            if entry.is_dir {
                if depth < 32 {
                    todo.push((at.join(&entry.name), depth + 1));
                }
            } else {
                count += 1;
            }
            if count >= COUNT_FILES_MAX {
                return format!("more than {COUNT_FILES_MAX} files");
            }
        }
    }
    match count {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    }
}

const COUNT_FILES_MAX: usize = 10_000;

/// One grant as a line: `profile origin kind`.
fn grant_line((profile, origin, kind): &(String, String, String)) -> String {
    format!("{profile} {origin} {kind}")
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "web-permissions",
            Effect::Local,
            "Say which sites may use the camera, the microphone or the device's motion without \
             asking (granted with always), per profile. Everything else a page asks for is asked \
             each time, and refused if the prompt is left.",
            here!(),
        )
        .run(|ed, _| {
            let grants = ed.web_permissions();
            if grants.is_empty() {
                ed.set_message(
                    "No site may use the camera, the microphone or motion without asking",
                );
            } else {
                let lines: Vec<String> = grants.iter().map(grant_line).collect();
                ed.set_message(format!("Always allowed: {}", lines.join("; ")));
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-revoke-permission",
            Effect::Local,
            "Take back a permission granted with always: read which (profile, origin and what), \
             or all, with completion. From Lisp, give it as \"default https://bank.example \
             camera\" or \"all\".",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(which)) => ed.web_revoke(which),
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("web-revoke-permission takes a string, not {other:?}"),
            )),
            None => {
                let grants = ed.web_permissions();
                if grants.is_empty() {
                    ed.set_message("No permission to take back");
                    return Ok(());
                }
                let mut candidates: Vec<Candidate> = grants
                    .iter()
                    .map(|grant| Candidate::new(grant_line(grant)))
                    .collect();
                candidates.push(Candidate::new("all"));
                ed.prompt(
                    Prompt::call("Take back permission: ", |ed, which| {
                        ed.web_revoke(which).map(|()| AfterPrompt::Done)
                    })
                    .candidates(candidates)
                    .require_match(true),
                )
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109
    // spec: web/browser#R110
    // spec: web/browser#R150
    #[test]
    fn what_a_page_says_is_one_short_line() {
        assert_eq!(
            one_line("  Transfer\n\n€100?\t\u{7}now "),
            "Transfer €100? now"
        );
        let long = "x".repeat(1000);
        assert_eq!(one_line(&long).chars().count(), MAX_SHOWN + 1);
    }

    #[test]
    fn grants_are_read_back_and_bad_lines_skipped() {
        let text = format!(
            "{MAGIC}\nallow\tdefault\thttps://bank.example\tcamera\n\
             allow\tdefault\thttps://x.example\tgeolocation\nnonsense\n"
        );
        let grants = parse_grants(&text);
        assert_eq!(grants.len(), 1);
        assert!(grants.contains(&(
            "default".to_owned(),
            "https://bank.example".to_owned(),
            "camera".to_owned()
        )));
        assert!(parse_grants("allow\tdefault\thttps://bank.example\tcamera\n").is_empty());
    }
}
