//! Services answered from Lisp (package model step 8, design §2.4, decision 0186).
//!
//! A Lisp runtime never answers while the core waits: invariant 5. So a service is
//! answered from Lisp one of two ways:
//!
//! - **later** (`provide-service`): a service the core can draw without for a while. Only
//!   `annotate` so far: the core asks the runtime's function as it calls any function of
//!   the registry ([`Editor::call_function`]), draws the prompt without the annotation, and
//!   keeps the answer for the open prompt, by candidate, once it comes.
//! - **pushed** (`service-set`): a service the core asks while drawing or dispatching a
//!   key (model R15). The runtime sets its answers ahead of time, per buffer or for every
//!   buffer, and the core reads them at once: `mode-name`, `buffer-icon`,
//!   `keep-in-session`, `default-directory`, `url-keywords`, `url-candidates`, `hold-quit`.
//!
//! Both are decided for the request that makes them ([`RequestKind::Provide`]): a guarded
//! principal answers a service only with a `service` grant (model R83). An answer is data,
//! checked against the service's type and bounded before the core keeps it. A Lisp
//! package's answers count only while it is enabled; `reload-init` drops them all, and a
//! buffer's go with it.

use std::collections::HashSet;
use std::path::PathBuf;

use edom_protocol::{error_kind, BufferId, Value, WireError};

use super::UrlCandidate;
use crate::editor::Editor;
use crate::function::FunctionOwner;
use crate::principal::RequestKind;

/// The services a Lisp function may answer later.
pub const LATER_FROM_LISP: &[&str] = &["annotate"];

/// The services a Lisp package answers by pushing its answers ahead of time.
pub const PUSHED_FROM_LISP: &[&str] = &[
    "mode-name",
    "buffer-icon",
    "keep-in-session",
    "default-directory",
    "url-keywords",
    "url-candidates",
    "hold-quit",
];

/// The icons a buffer's mode line may draw (`ui.css`).
const BUFFER_ICONS: &[&str] = &["file", "terminal", "folder", "web", "branch"];

/// The most functions answering services from Lisp, every package's together.
pub const LISP_PROVIDERS_MAX: usize = 64;

/// The most pushed answers kept, every package's together.
pub const PUSHED_MAX: usize = 4_096;

/// The most entries of a pushed list (`url-keywords`, `url-candidates`).
pub const PUSHED_LIST_MAX: usize = 1_000;

/// The most characters of a Lisp annotation shown.
pub const ANNOTATION_MAX: usize = 200;

/// The most distinct mode names Lisp may push in a session: each is kept for its life.
const MODE_NAMES_MAX: usize = 256;

/// A Lisp function that answers a service later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LispProvider {
    pub(crate) service: &'static str,
    pub(crate) function: String,
    /// The runtime loader's name for its package's file.
    pub(crate) package: String,
}

/// A pushed answer, checked.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Answer {
    Text(&'static str),
    Flag(bool),
    Path(PathBuf),
    Keywords(Vec<(String, String)>),
    Candidates(Vec<UrlCandidate>),
}

#[derive(Debug, Clone, PartialEq)]
struct Pushed {
    service: &'static str,
    buffer: Option<BufferId>,
    package: String,
    answer: Answer,
}

/// What the Lisp runtimes answer: the functions that answer later and the pushed answers.
#[derive(Default)]
pub(crate) struct LispServices {
    providers: Vec<LispProvider>,
    pushed: Vec<Pushed>,
    mode_names: HashSet<&'static str>,
    /// An annotation came since the last poll: the prompt is drawn again.
    pub(crate) arrived: bool,
}

impl LispServices {
    pub(crate) fn forget_buffer(&mut self, buffer: BufferId) {
        self.pushed.retain(|p| p.buffer != Some(buffer));
    }
}

/// The service named `name` as kept, when Lisp may answer it.
fn service_name(name: &str) -> Option<&'static str> {
    LATER_FROM_LISP
        .iter()
        .chain(PUSHED_FROM_LISP)
        .find(|s| **s == name)
        .copied()
}

fn bad(message: String) -> WireError {
    WireError::new(crate::minibuffer::BAD_INPUT, message)
}

/// A string of at most `max` characters, with no control characters.
fn short_text(service: &str, value: &Value, max: usize) -> Result<String, WireError> {
    match value {
        Value::Str(text)
            if !text.is_empty()
                && text.chars().count() <= max
                && !text.chars().any(char::is_control) =>
        {
            Ok(text.clone())
        }
        _ => Err(bad(format!(
            "{service} is answered with a string of 1 to {max} characters on one line"
        ))),
    }
}

/// `value` checked against what `service` answers.
fn check_answer(service: &'static str, value: &Value) -> Result<Answer, WireError> {
    let list = |value: &Value| -> Result<Vec<Value>, WireError> {
        match value {
            Value::List(items) if items.len() <= PUSHED_LIST_MAX => Ok(items.clone()),
            _ => Err(bad(format!(
                "{service} is answered with a list of at most {PUSHED_LIST_MAX} entries"
            ))),
        }
    };
    match service {
        "buffer-icon" => match value {
            Value::Str(icon) => BUFFER_ICONS
                .iter()
                .find(|i| **i == icon.as_str())
                .map(|i| Answer::Text(i))
                .ok_or_else(|| bad(format!("buffer-icon is one of {}", BUFFER_ICONS.join(", ")))),
            _ => Err(bad(format!(
                "buffer-icon is one of {}",
                BUFFER_ICONS.join(", ")
            ))),
        },
        "keep-in-session" | "hold-quit" => match value {
            Value::Bool(b) => Ok(Answer::Flag(*b)),
            _ => Err(bad(format!("{service} is answered with #t or #f"))),
        },
        "default-directory" => {
            let text = short_text(service, value, 4_096)?;
            let path = PathBuf::from(&text);
            match path.is_absolute() {
                true => Ok(Answer::Path(path)),
                false => Err(bad(format!(
                    "default-directory is an absolute path: {text}"
                ))),
            }
        }
        "url-keywords" => list(value)?
            .iter()
            .map(|entry| match entry {
                Value::List(pair) if pair.len() == 2 => Ok((
                    short_text(service, &pair[0], 64)?,
                    short_text(service, &pair[1], 2_048)?,
                )),
                _ => Err(bad("url-keywords' entries are (KEYWORD URL)".to_owned())),
            })
            .collect::<Result<_, _>>()
            .map(Answer::Keywords),
        "url-candidates" => list(value)?
            .iter()
            .map(|entry| match entry {
                Value::List(e) if e.len() == 2 || e.len() == 3 => Ok((
                    short_text(service, &e[0], 400)?,
                    short_text(service, &e[1], 2_048)?,
                    match e.get(2) {
                        None => None,
                        Some(v) if v.is_nil() => None,
                        Some(v) => Some(short_text(service, v, 400)?),
                    },
                )),
                _ => Err(bad(
                    "url-candidates' entries are (NAME URL [TITLE])".to_owned()
                )),
            })
            .collect::<Result<_, _>>()
            .map(Answer::Candidates),
        _ => Err(bad(format!("{service} is not pushed"))),
    }
}

/// Whether `service`'s answers are a buffer's.
fn per_buffer(service: &str) -> bool {
    matches!(
        service,
        "mode-name" | "buffer-icon" | "keep-in-session" | "default-directory"
    )
}

impl Editor {
    /// Have Lisp function `function` of package `package` answer service `service` later
    /// (protocol 28's `provide-service`). Only a service the core can draw without
    /// (`annotate`); one it asks while drawing or dispatching a key is answered from Lisp
    /// only by pushed data (`not-sync`, model R15). The function must be the package's own.
    /// Decided for the package in the chain of the request served now (model R83).
    pub fn lisp_provide_service(
        &mut self,
        service: &str,
        function: &str,
        package: &str,
    ) -> Result<(), WireError> {
        let shown = crate::unicode::shown_name(service, 200);
        let Some(service) = service_name(service) else {
            return Err(bad(format!(
                "no service {shown} answered from Lisp: {} later, {} pushed",
                LATER_FROM_LISP.join(", "),
                PUSHED_FROM_LISP.join(", ")
            )));
        };
        if !LATER_FROM_LISP.contains(&service) {
            return Err(WireError::new(
                error_kind::NOT_SYNC,
                format!(
                    "{service} is asked while drawing or dispatching a key, which never waits \
                     for Lisp: push its answers with service-set"
                ),
            ));
        }
        self.decide_provide(service, Some(package))?;
        match self.function_info(function) {
            Some(info) if info.owner == FunctionOwner::Lisp(package.to_owned()) => {}
            _ => {
                return Err(WireError::new(
                    error_kind::UNKNOWN_FUNCTION,
                    format!(
                        "{} is no function of {}'s",
                        crate::unicode::shown_name(function, 200),
                        crate::unicode::shown_name(package, 200)
                    ),
                ))
            }
        }
        let services = &mut self.packages.hooks.lisp_services;
        services
            .providers
            .retain(|p| !(p.service == service && p.package == package));
        if services.providers.len() >= LISP_PROVIDERS_MAX {
            return Err(bad(format!(
                "{LISP_PROVIDERS_MAX} Lisp functions answer services already"
            )));
        }
        services.providers.push(LispProvider {
            service,
            function: function.to_owned(),
            package: package.to_owned(),
        });
        self.refresh_annotations();
        Ok(())
    }

    /// Set package `package`'s pushed answer of service `service` for `buffer` (`None`: a
    /// service that is not a buffer's) to `value`, nil taking it back (protocol 28's
    /// `service-set`). Decided for the request served now (model R83).
    pub fn lisp_service_set(
        &mut self,
        service: &str,
        buffer: Option<BufferId>,
        value: &Value,
        package: &str,
    ) -> Result<(), WireError> {
        let shown = crate::unicode::shown_name(service, 200);
        let Some(service) = service_name(service).filter(|s| PUSHED_FROM_LISP.contains(s)) else {
            return Err(bad(format!(
                "{shown} is not answered by pushed data: {} are",
                PUSHED_FROM_LISP.join(", ")
            )));
        };
        match (per_buffer(service), buffer) {
            (true, None) => return Err(bad(format!("{service} is answered for a buffer"))),
            (false, Some(_)) => {
                return Err(bad(format!(
                    "{service} is answered for every buffer: give #f"
                )))
            }
            (true, Some(buffer)) => {
                self.buf(buffer)?;
            }
            (false, None) => {}
        }
        self.decide_provide(service, None)?;
        let same = |p: &Pushed| p.service == service && p.buffer == buffer && p.package == package;
        if value.is_nil() {
            self.packages
                .hooks
                .lisp_services
                .pushed
                .retain(|p| !same(p));
            return Ok(());
        }
        let answer = match (service, value) {
            ("mode-name", Value::Str(_)) => {
                let text = short_text(service, value, 40)?;
                let names = &mut self.packages.hooks.lisp_services.mode_names;
                match names.get(text.as_str()) {
                    Some(name) => Answer::Text(name),
                    None if names.len() >= MODE_NAMES_MAX => {
                        return Err(bad(format!(
                            "{MODE_NAMES_MAX} mode names were pushed already: {}",
                            crate::unicode::shown_name(text.as_str(), 40)
                        )))
                    }
                    None => {
                        let name = crate::lisp_settings::intern(&text);
                        names.insert(name);
                        Answer::Text(name)
                    }
                }
            }
            ("mode-name", _) => return Err(bad("mode-name is answered with a string".to_owned())),
            _ => check_answer(service, value)?,
        };
        let services = &mut self.packages.hooks.lisp_services;
        services.pushed.retain(|p| !same(p));
        if services.pushed.len() >= PUSHED_MAX {
            return Err(bad(format!("{PUSHED_MAX} answers are pushed already")));
        }
        services.pushed.push(Pushed {
            service,
            buffer,
            package: package.to_owned(),
            answer,
        });
        Ok(())
    }

    /// Decide [`RequestKind::Provide`] for `package` (when it names a guarded principal) in
    /// the chain of the request served now.
    fn decide_provide(&mut self, service: &str, package: Option<&str>) -> Result<(), WireError> {
        let request = RequestKind::Provide { service };
        match package.and_then(|p| self.principal_of_package(p)) {
            Some(adder) => {
                let principal = crate::principal::Principal::named(&adder);
                self.with_principal(principal, |ed| ed.decide_now(request))?;
            }
            None => self.decide_now(request)?,
        }
        Ok(())
    }

    /// Whether a Lisp package's answers count now: not while it is disabled.
    fn lisp_answer_counts(&self, package: &str) -> bool {
        self.disabled_lisp_package_of(package).is_none()
    }

    /// The pushed answers of `service` for `buffer`, first pushed first.
    pub(crate) fn pushed_answers<'a>(
        &'a self,
        service: &'a str,
        buffer: Option<BufferId>,
    ) -> impl Iterator<Item = &'a Answer> + 'a {
        self.packages
            .hooks
            .lisp_services
            .pushed
            .iter()
            .filter(move |p| p.service == service && p.buffer == buffer)
            .filter(|p| self.lisp_answer_counts(&p.package))
            .map(|p| &p.answer)
    }

    /// The pushed text of `service` for `buffer` (`mode-name`, `buffer-icon`).
    pub(crate) fn pushed_text(&self, service: &str, buffer: BufferId) -> Option<&'static str> {
        self.pushed_answers(service, Some(buffer))
            .find_map(|a| match a {
                Answer::Text(t) => Some(*t),
                _ => None,
            })
    }

    /// The pushed flag of `service` for `buffer`, or for every buffer.
    pub(crate) fn pushed_flag(&self, service: &str, buffer: Option<BufferId>) -> Option<bool> {
        self.pushed_answers(service, buffer).find_map(|a| match a {
            Answer::Flag(b) => Some(*b),
            _ => None,
        })
    }

    /// Whether any pushed `hold-quit` holds a quit.
    pub(crate) fn pushed_hold_quit(&self) -> bool {
        self.pushed_answers("hold-quit", None)
            .any(|a| matches!(a, Answer::Flag(true)))
    }

    /// The pushed default directory of `buffer`.
    pub(crate) fn pushed_default_directory(&self, buffer: BufferId) -> Option<PathBuf> {
        self.pushed_answers("default-directory", Some(buffer))
            .find_map(|a| match a {
                Answer::Path(p) => Some(p.clone()),
                _ => None,
            })
    }

    /// The pushed URL keywords, every package's.
    pub(crate) fn pushed_url_keywords(&self) -> Vec<(String, String)> {
        self.pushed_answers("url-keywords", None)
            .flat_map(|a| match a {
                Answer::Keywords(k) => k.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The pushed URL candidates, every package's.
    pub(crate) fn pushed_url_candidates(&self) -> Vec<UrlCandidate> {
        self.pushed_answers("url-candidates", None)
            .flat_map(|a| match a {
                Answer::Candidates(c) => c.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The Lisp functions that answer `service` later, of packages not disabled, first
    /// provided first.
    pub(crate) fn lisp_providers(&self, service: &str) -> Vec<LispProvider> {
        self.packages
            .hooks
            .lisp_services
            .providers
            .iter()
            .filter(|p| p.service == service && self.lisp_answer_counts(&p.package))
            .cloned()
            .collect()
    }

    /// Ask the Lisp annotators for the candidates the open prompt drew without their
    /// annotation (design §2.4): each answer is kept for the prompt, by candidate, and the
    /// prompt is drawn again. Called between frames. Returns whether an answer came since
    /// the last call.
    pub(crate) fn lisp_annotations_poll(&mut self) -> bool {
        let wanted = match self.minibuffer() {
            Some(minibuffer) => (minibuffer.serial(), minibuffer.take_lisp_wanted()),
            None => (0, Vec::new()),
        };
        let (serial, wanted) = wanted;
        let providers = self.lisp_providers("annotate");
        for want in wanted {
            self.ask_lisp_annotator(serial, want, providers.clone());
        }
        std::mem::take(&mut self.packages.hooks.lisp_services.arrived)
    }

    /// Ask the first of `providers` to annotate `want`; on no answer, the next; when none
    /// answers, the candidate's own note is kept.
    fn ask_lisp_annotator(
        &mut self,
        serial: u64,
        want: crate::minibuffer::LispAnnotation,
        mut providers: Vec<LispProvider>,
    ) {
        if providers.is_empty() {
            let note = want.note.clone();
            self.lisp_annotation_arrived(serial, want, note);
            return;
        }
        let provider = providers.remove(0);
        let args = vec![
            Value::Str(want.category.to_owned()),
            Value::Str(format!("{}{}", want.base, want.text)),
        ];
        self.call_function(&provider.function, args, move |ed, answer| match answer {
            Ok(Value::Str(text)) if text.is_empty() => {
                ed.lisp_annotation_arrived(serial, want, None)
            }
            Ok(Value::Str(text)) => {
                let text: String = text
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(ANNOTATION_MAX)
                    .collect();
                ed.lisp_annotation_arrived(serial, want, Some(text))
            }
            // No answer, or one of no use: the next annotator is asked.
            _ => ed.ask_lisp_annotator(serial, want, providers),
        });
    }

    fn lisp_annotation_arrived(
        &mut self,
        serial: u64,
        want: crate::minibuffer::LispAnnotation,
        annotation: Option<String>,
    ) {
        if let Some(minibuffer) = self.minibuffer().filter(|m| m.serial() == serial) {
            minibuffer.keep_annotation(want, annotation);
            self.packages.hooks.lisp_services.arrived = true;
        }
    }
}
