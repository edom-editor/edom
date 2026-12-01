//! One decision point (spec/security/principals.md#R78, P7): every question of the form
//! "may this principal do this here" that the core asks goes through [`Editor::decide`],
//! over the exhaustive [`RequestKind`]. The principal and its chain come with the request
//! ([`Request`]); nothing here reads who acts now.
//!
//! The answer depends on the principal, its chain, the kind and the object it names, and
//! on nothing about the path that delivered the request (P5): a key, an invoke, a hook's
//! run, a timer, a prompt's action, a macro's playback, a lazy call, a replay and a mode
//! body all come here with the principal their work item carries.

use edom_protocol::{error_kind, BufferId, Effect, Op, Query, Value, WireError};

use super::{owner_only_refusal, Principal};
use crate::editor::Editor;
use crate::grants::Grant;

/// What a request asks for. No variant is a catch-all, and [`Editor::decide`] matches
/// every one without a wildcard, so a new kind of request does not compile until it is
/// decided (P7).
#[derive(Debug, Clone, Copy)]
pub enum RequestKind<'a> {
    /// Run native command `name` with `args` (R17, R18; the owner-only ones, P12).
    RunNative { name: &'a str, args: &'a [Value] },
    /// Run Lisp command `name` (R61).
    RunLisp { name: &'a str },
    /// Run command `name`, declared `effect`, while a keyboard macro or `.` plays
    /// (kmacro R60, evil R138): what a playback may run, whoever plays it.
    RunInPlayback { name: &'a str, effect: Effect },
    /// Run command `name` in `buffer` while a prompt is open (R24).
    RunInPrompt { name: &'a str, buffer: BufferId },
    /// Accept the open prompt, which `opener` opened (SEC-0091).
    AcceptPrompt { opener: Option<&'a Principal> },
    /// Answer a question only the owner answers (grants-trust R47, R48; P12). `by_key`:
    /// the accepting command ran from a key.
    AnswerOwnerQuestion { by_key: bool },
    /// Change the open prompt with a Lisp batch on `buffer` (R24, minibuffer R85).
    EditPrompt { buffer: BufferId, ops: &'a [Op] },
    /// Edit `buffer` (R51): a buffer that takes only the owner's edits.
    EditBuffer { buffer: BufferId },
    /// A Lisp batch of `ops` on `buffer` reaching only its buffer's nodes (tree R65).
    Batch { buffer: BufferId, ops: &'a [Op] },
    /// Open a prompt (R36's count).
    OpenPrompt,
    /// Answer `query` asked in `buffer` (R28, D30; a page's text, browser-security R29).
    Query { buffer: BufferId, query: &'a Query },
    /// Set setting `name` in `buffer` (`setq-local`), `elsewhere` than the buffer the
    /// command runs in: not a prompt's it did not open (R34), only its own settings
    /// (settings-hooks-modes R83).
    SetLocalSetting {
        name: &'a str,
        buffer: BufferId,
        elsewhere: bool,
    },
    /// Read the file at `path` (already resolved) for a prompt's preview, with no
    /// question: a guarded opener only under a file grant of its own, looked at and not
    /// used up (R58).
    PreviewFile { path: &'a std::path::Path },
    /// Copy the page `buffer` shows (browser-security R44).
    CopyPage { buffer: BufferId },
    /// Start `program` with `args` (R83, P8): the owner's code holds every program; a
    /// guarded principal, and every one of its chain, only a `process` grant that covers
    /// the program with these arguments.
    StartProgram {
        program: &'a str,
        args: &'a [String],
    },

    /// Read the pasteboard (`+`, `*`) (R33).
    ReadPasteboard,
    /// Put a kill on the pasteboard (R33).
    KillToPasteboard,
    /// Record, play or change keyboard macros (kmacro R70).
    Macros { name: &'a str },
    /// Evaluate code with the owner's rights: an evaluator command, the expression
    /// register (SEC-0088, evil R145).
    Evaluate { what: &'a str },
    /// Make `buffer`, which remote control or another launch opened and holds, the
    /// owner's by his act (remote-control R98.2, R117; principals R82).
    ReleaseHold { buffer: BufferId },
    /// Name an evil register, or have what is typed kept as the owner's (`.`, `:`, a macro
    /// being recorded, the last insert) (evil R105, R146; kmacro R50).
    KeepAsOwners,
    /// Run command `name` by remote control's `command` grant: a handle on the definition
    /// the grant was first used on (remote-control R127, R85; R90).
    RunByRemoteControlGrant { name: &'a str },
    /// Call function `name` of the export registry (decision 0184, spec/packages/model.md
    /// R16, R17): `owner` is the guarded principal whose cell it is, `None` for the core's,
    /// a native package's and the owner's. A guarded link of the chain calls only its own
    /// functions, the core's, and those a `function` grant names; a cell for the owner's
    /// callers alone, or one that evaluates code, is called by no guarded link.
    CallFunction {
        name: &'a str,
        owner: Option<&'a str>,
        callers: crate::function::Callers,
        evaluates: bool,
    },
    /// Put advice on `name`, a command or a function of the export registry (decision
    /// 0185, spec/packages/model.md R18): `owner` is the guarded principal whose it is,
    /// `None` for the core's, a native package's and the owner's. A guarded link of the
    /// chain advises only its own, and another's with an `advise` grant naming it; what
    /// only the owner's code may run (`owner_only`: an owner-only function, a command that
    /// evaluates) it never advises, granted or not.
    Advise {
        name: &'a str,
        owner: Option<&'a str>,
        owner_only: bool,
    },
    /// Add a function to hook `name` (package model step 8, spec/packages/model.md R83,
    /// R84): `owner` is the guarded principal that defined it, `None` for the core's, a
    /// native package's and the owner's; `core` says it is edom's own (an event of the core,
    /// a mode's hook), which any principal hears. A guarded link hears its own hooks, the
    /// core's, and another's with a `hook` grant naming it; an `owner_only` hook no guarded
    /// link hears, granted or not.
    Subscribe {
        name: &'a str,
        owner: Option<&'a str>,
        core: bool,
        owner_only: bool,
    },
    /// Run hook `name`'s functions (model R19): only its own package does, and the owner's
    /// code. `owner` is the guarded principal that defined it, as for `Subscribe`.
    RunHook {
        name: &'a str,
        owner: Option<&'a str>,
    },
    /// Answer service `service` (`provide-service`, or pushed answers with `service-set`,
    /// model R83): the owner's code answers any; a guarded link only with a `service` grant
    /// naming it.
    Provide { service: &'a str },
}

/// Why a request was refused, and the grant the owner could be asked for, if one would
/// let it.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub error: WireError,
    pub ask: Option<Grant>,
}

impl From<WireError> for Refusal {
    fn from(error: WireError) -> Refusal {
        Refusal { error, ask: None }
    }
}

impl From<Refusal> for WireError {
    fn from(refusal: Refusal) -> WireError {
        refusal.error
    }
}

/// What [`Editor::decide`] answers.
pub type Decision = Result<(), Refusal>;

/// A request's principal and the chain it runs in: what a decision is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub principal: Principal,
    /// The other principals of the chain (guarded ones' names, R62).
    pub chain: Vec<String>,
}

impl Request {
    /// Every guarded principal of the request: its own and its chain's, each once.
    pub fn guarded(&self) -> Vec<Principal> {
        let mut links: Vec<Principal> = Vec::new();
        if self.principal.is_guarded() {
            links.push(self.principal.clone());
        }
        for name in &self.chain {
            let link = Principal::named(name);
            if !links.iter().any(|l| l.same_party(&link)) {
                links.push(link);
            }
        }
        links
    }
}

/// The commands P12 keeps for a front-end event of the owner's: what changes what he
/// trusts and granted, quits, restarts and reloads, restores and clears. Not
/// `use-package-declare`, which asks (his init file may ask, not answer).
pub(crate) fn needs_owner_at_front_end(name: &str, args: &[Value]) -> bool {
    (super::owner_only_command(name) && !crate::kmacro::MACRO_COMMANDS.contains(&name)
        || super::clears_every_site(name, args))
        && name != "use-package-declare"
}

fn denied(message: String) -> Refusal {
    WireError::new(error_kind::EFFECT_DENIED, message).into()
}

impl Editor {
    /// The request served now: its principal and chain, as the entry that serves it set
    /// them from the request or the work item.
    pub fn request(&self) -> Request {
        Request {
            principal: self.acting.clone(),
            chain: self.acting_chain.clone(),
        }
    }

    /// Decide whether `request` may do `kind` (P7). The one place a principal is judged.
    pub fn decide(&mut self, request: &Request, kind: RequestKind<'_>) -> Decision {
        let principal = &request.principal;
        let guarded = request.guarded();
        match kind {
            RequestKind::RunNative { name, args } => {
                if needs_owner_at_front_end(name, args) && !principal.is_owner_at_front_end() {
                    let who = principal.label();
                    return Err(denied(match principal.is_guarded() {
                        true => owner_only_refusal(&who, name),
                        // The owner's runtime, edom by itself, a key read again: P12.
                        false => format!(
                            "{name} runs only from a key, click or menu of the owner's, not \
                             for {who}"
                        ),
                    }));
                }
                for link in &guarded {
                    self.principal_may_run(&link.label(), name, args)?;
                }
                Ok(())
            }
            RequestKind::RunLisp { name } => {
                for link in &guarded {
                    self.principal_may_run_lisp(&link.label(), name)?;
                }
                Ok(())
            }
            RequestKind::RunInPlayback { name, effect } => {
                self.kmacro_may_run(name, effect)?;
                self.evil_dot_may_run(name, effect)?;
                Ok(())
            }
            RequestKind::RunInPrompt { name, buffer } => {
                let Some(who) = principal.guarded_str() else {
                    return Ok(());
                };
                let in_prompt = self
                    .minibuffer()
                    .is_some_and(|active| active.buffer() == buffer);
                if in_prompt && self.prompt_opener() != Some(who) {
                    return Err(denied(format!(
                        "{} may not run {name} in a prompt it did not open",
                        crate::unicode::shown_name(who, 80)
                    )));
                }
                Ok(())
            }
            RequestKind::AcceptPrompt { opener } => {
                if principal.is_guarded() && !opener.is_some_and(|o| o.same_party(principal)) {
                    return Err(denied(format!(
                        "{} may not accept a prompt it did not open",
                        principal.label()
                    )));
                }
                Ok(())
            }
            RequestKind::AnswerOwnerQuestion { by_key } => {
                // Decided on the key's source, carried with it (grants-trust R48): a key
                // typed on the front end now; not one remote control fed, one read
                // again, nor the owner's runtime's request (P12).
                let typed = principal
                    .owner_proof()
                    .and_then(|proof| proof.input_event())
                    .is_some_and(|event| event == super::InputEvent::Key);
                if !(by_key && typed) {
                    return Err(denied(
                        "Only a key typed by the owner answers this question".to_owned(),
                    ));
                }
                // Read after the question became visible plus the delay, on the editor's
                // clock (R89): a key read ahead of it, however late it is handled, is not
                // an answer to it.
                let read = principal.owner_proof().and_then(super::OwnerProof::read_at);
                let shown = self.minibuffer().map(|active| active.seen_at());
                if let (Some(read), Some(shown)) = (read, shown) {
                    if !self.question_delay.is_zero() && read < shown + self.question_delay {
                        return Err(denied(
                            "A key typed as the question appeared does not answer it".to_owned(),
                        ));
                    }
                }
                Ok(())
            }
            RequestKind::EditPrompt { buffer, ops } => {
                self.refuse_owner_prompt_edit(principal, buffer, ops)?;
                Ok(())
            }
            RequestKind::EditBuffer { buffer } => {
                let owners = self
                    .tree
                    .buffer(buffer)
                    .is_some_and(crate::buffer::Buffer::is_owner_edits_only);
                if owners && principal.is_guarded() {
                    return Err(denied(format!(
                        "{} may not edit {}: only the owner edits it",
                        crate::unicode::shown_name(&principal.label(), 200),
                        crate::unicode::shown_name(
                            self.buffer_name(buffer).unwrap_or("this buffer"),
                            200
                        )
                    )));
                }
                Ok(())
            }
            RequestKind::Batch { buffer, ops } => {
                if let Some(who) = principal.guarded_str() {
                    self.check_batch_reach(who, buffer, ops)?;
                }
                Ok(())
            }
            RequestKind::OpenPrompt => {
                if let Some(who) = principal.guarded_name() {
                    self.count_prompt_of(&who)?;
                }
                Ok(())
            }
            RequestKind::Query { buffer, query } => {
                self.refuse_secret_query(buffer, query)?;
                // The owner's settings are no other principal's to read (R59, D29).
                if let (Query::Setting { name }, Some(who)) = (query, principal.guarded_name()) {
                    self.principal_may_read_setting(&who, name)?;
                }
                if principal.is_guarded() && !crate::web::reading::reads_nothing(query) {
                    let pages = self.query_pages(buffer, query);
                    // Every principal of the chain may read it, or none does (R62).
                    for link in &guarded {
                        self.refuse_pages(&link.label(), pages.clone())
                            .map_err(|(error, ask)| Refusal { error, ask })?;
                    }
                }
                Ok(())
            }
            RequestKind::SetLocalSetting {
                name,
                buffer,
                elsewhere,
            } => {
                let Some(who) = principal.guarded_name() else {
                    return Ok(());
                };
                let concealed = self
                    .buffer(buffer)
                    .is_some_and(crate::buffer::Buffer::is_concealed);
                let owners_prompt = self.minibuffer_buffer() == Some(buffer)
                    && self.minibuffer().is_some_and(|m| m.owner_only());
                if concealed || owners_prompt {
                    return Err(denied(format!(
                        "{who} may not set a setting of the buffer of a prompt it did not open"
                    )));
                }
                // Only its own settings: the owner's `fill-column`, a mode's switch or
                // another package's setting are not its to set, in any buffer
                // (spec/input/settings-hooks-modes.md#R83).
                if elsewhere || !self.setting_is_principals(name, &who) {
                    return Err(WireError::new(
                        crate::grants::NOT_GRANTED,
                        format!(
                            "setq-local: only the owner sets {}: it is not a setting of {}",
                            crate::unicode::shown_name(name, 200),
                            crate::unicode::shown_name(&who, 200)
                        ),
                    )
                    .into());
                }
                Ok(())
            }
            RequestKind::PreviewFile { path } => {
                let Some(who) = principal.grant_name() else {
                    // The owner's side reads any; nobody (P9) and a page none.
                    return match principal.is_guarded() {
                        false => Ok(()),
                        true => Err(denied(format!(
                            "{} may not read {}",
                            principal.label(),
                            path.display()
                        ))),
                    };
                };
                let granted = self.grants().allows(&Grant::new(
                    who,
                    crate::grants::GrantKind::File,
                    path.to_string_lossy(),
                ));
                match granted {
                    true => Ok(()),
                    false => Err(denied(format!("{who} may not read {}", path.display()))),
                }
            }
            RequestKind::StartProgram { program, args } => {
                // Nobody (P9) and a page hold no program.
                if matches!(principal, Principal::Unknown | Principal::Page(_)) {
                    return Err(denied(format!(
                        "{} may not run {program}",
                        principal.label()
                    )));
                }
                let wanted = crate::grants::ProgramGrant::run(program, args);
                for link in &guarded {
                    let Some(who) = link.grant_name() else {
                        return Err(denied(format!("{} may not run {program}", link.label())));
                    };
                    let grant = Grant::new(who, crate::grants::GrantKind::Process, wanted.clone());
                    if !self.grants().allows(&grant) {
                        return Err(Refusal {
                            error: WireError::new(
                                crate::grants::NOT_GRANTED,
                                format!(
                                    "{} may not run {program}: the owner has not allowed it \
                                     (list-grants)",
                                    crate::process::Principal::lisp(
                                        crate::unicode::shown_name(who, 200),
                                        None
                                    )
                                ),
                            ),
                            ask: Some(Grant::new(who, crate::grants::GrantKind::Process, program)),
                        });
                    }
                }
                Ok(())
            }
            RequestKind::CopyPage { buffer } => {
                let pages: Vec<_> = self.reading_page_of(buffer).into_iter().collect();
                for link in &guarded {
                    self.refuse_pages(&link.label(), pages.clone())
                        .map_err(|(error, _)| error)?;
                }
                Ok(())
            }

            RequestKind::ReadPasteboard => match principal.is_guarded() {
                true => Err(denied(format!(
                    "{} may not read the pasteboard: only the owner's commands use the + and * \
                     registers",
                    crate::unicode::shown_name(&principal.label(), 80)
                ))),
                false => Ok(()),
            },
            RequestKind::KillToPasteboard => match principal.is_guarded() {
                true => Err(denied(format!(
                    "{} kills stay off the pasteboard",
                    principal.label()
                ))),
                false => Ok(()),
            },
            RequestKind::Macros { name } => match principal.is_guarded() {
                true => Err(denied(format!(
                    "{} may not run {name}: only the owner records and plays keyboard macros",
                    crate::unicode::shown_name(&principal.label(), 80)
                ))),
                false => Ok(()),
            },
            RequestKind::Evaluate { what } => match principal.is_guarded() {
                true => Err(denied(format!(
                    "{} may not use {what}: it evaluates as you",
                    crate::unicode::shown_name(&principal.label(), 80)
                ))),
                false => Ok(()),
            },
            RequestKind::ReleaseHold { buffer } => {
                let Some(read_at) = principal.owner_proof().and_then(|p| p.read_at()) else {
                    return Err(denied(
                        "only a key, click or menu of the owner's takes a hold".to_owned(),
                    ));
                };
                match self.remote_control_made_current(buffer) {
                    Some(at) if read_at < at + self.question_delay => Err(denied(
                        "a key read as the buffer appeared was typed for another".to_owned(),
                    )),
                    _ => Ok(()),
                }
            }
            RequestKind::KeepAsOwners => match principal.is_guarded() {
                true => Err(denied(format!(
                    "what {} types is not kept as the owner's",
                    principal.label()
                ))),
                false => Ok(()),
            },
            RequestKind::CallFunction {
                name,
                owner,
                callers,
                evaluates,
            } => {
                let shown = crate::unicode::shown_name(name, 200);
                for link in &guarded {
                    let who = link.label();
                    // A native package (decision 0187): its own, or what its manifest
                    // declares, owner-only cells included.
                    let own = matches!(
                        self.function_info(name).map(|i| i.owner),
                        Some(crate::function::FunctionOwner::Native(p)) if p == who
                    );
                    if let Some(decided) =
                        self.native_link(&who, crate::grants::GrantKind::Function, name, own)
                    {
                        decided?;
                        continue;
                    }
                    if owner == Some(who.as_str()) && !evaluates {
                        continue;
                    }
                    if evaluates {
                        return Err(denied(format!(
                            "{who} may not call {shown}: it evaluates code with the owner's \
                             rights"
                        )));
                    }
                    if callers == crate::function::Callers::Owner {
                        return Err(denied(format!(
                            "{who} may not call {shown}: only the owner's code calls it"
                        )));
                    }
                    let Some(grantee) = link.grant_name() else {
                        return Err(denied(format!("{who} may not call {shown}")));
                    };
                    let grant = Grant::new(grantee, crate::grants::GrantKind::Function, name);
                    if !self.grants().allows(&grant) {
                        let theirs = match owner {
                            Some(owner) => crate::unicode::shown_name(owner, 200).to_string(),
                            None => "the owner".to_owned(),
                        };
                        return Err(Refusal {
                            error: WireError::new(
                                crate::grants::NOT_GRANTED,
                                format!(
                                    "{who} may not call {shown}, a function of {theirs}'s: \
                                     the owner has not allowed it (a function grant)"
                                ),
                            ),
                            ask: Some(grant),
                        });
                    }
                }
                Ok(())
            }
            RequestKind::Advise {
                name,
                owner,
                owner_only,
            } => {
                // Refused as `not-allowed` (settings-hooks-modes R76).
                let not_allowed = |message: String| -> Refusal {
                    WireError::new(crate::remote_control::error::NOT_ALLOWED, message).into()
                };
                let shown = crate::unicode::shown_name(name, 200);
                for link in &guarded {
                    let who = link.label();
                    let own = match self.function_info(name) {
                        Some(info) => matches!(
                            info.owner,
                            crate::function::FunctionOwner::Native(p) if p == who
                        ),
                        None => self.package_of_command(name) == Some(who.as_str()),
                    };
                    if let Some(decided) =
                        self.native_link(&who, crate::grants::GrantKind::Advise, name, own)
                    {
                        decided?;
                        continue;
                    }
                    if owner_only {
                        return Err(not_allowed(format!(
                            "{who} may not advise {shown}: only the owner's code runs it"
                        )));
                    }
                    if owner == Some(who.as_str()) {
                        continue;
                    }
                    let Some(grantee) = link.grant_name() else {
                        return Err(not_allowed(format!(
                            "{who} may advise only its own commands and functions"
                        )));
                    };
                    let grant = Grant::new(grantee, crate::grants::GrantKind::Advise, name);
                    if !self.grants().allows(&grant) {
                        let theirs = match owner {
                            Some(owner) => crate::unicode::shown_name(owner, 200).to_string(),
                            None => "the owner".to_owned(),
                        };
                        return Err(Refusal {
                            ask: Some(grant),
                            ..not_allowed(format!(
                                "{who} may advise only its own commands and functions: {shown} \
                                 is {theirs}'s, and the owner has not allowed it (an advise \
                                 grant)"
                            ))
                        });
                    }
                }
                Ok(())
            }
            RequestKind::Subscribe {
                name,
                owner,
                core,
                owner_only,
            } => {
                let not_allowed = |message: String| -> Refusal {
                    WireError::new(crate::remote_control::error::NOT_ALLOWED, message).into()
                };
                let shown = crate::unicode::shown_name(name, 200);
                for link in &guarded {
                    let who = link.label();
                    let own = (core && !owner_only)
                        || matches!(
                            self.hook_owner(name),
                            Some(crate::function::FunctionOwner::Native(p)) if p == who
                        )
                        || self.native_names_own(&who, name);
                    if let Some(decided) =
                        self.native_link(&who, crate::grants::GrantKind::Hook, name, own)
                    {
                        decided?;
                        continue;
                    }
                    if owner_only {
                        return Err(not_allowed(format!(
                            "{who} may not hear {shown}: only the owner's code hears it"
                        )));
                    }
                    if core || owner == Some(who.as_str()) {
                        continue;
                    }
                    let Some(grantee) = link.grant_name() else {
                        return Err(not_allowed(format!(
                            "{who} may hear only its own hooks and the core's"
                        )));
                    };
                    let grant = Grant::new(grantee, crate::grants::GrantKind::Hook, name);
                    if !self.grants().allows(&grant) {
                        let theirs = match owner {
                            Some(owner) => crate::unicode::shown_name(owner, 200).to_string(),
                            None => "the owner".to_owned(),
                        };
                        return Err(Refusal {
                            ask: Some(grant),
                            ..not_allowed(format!(
                                "{who} may hear only its own hooks and the core's: {shown} is \
                                 {theirs}'s, and the owner has not allowed it (a hook grant)"
                            ))
                        });
                    }
                }
                Ok(())
            }
            RequestKind::RunHook { name, owner } => {
                let shown = crate::unicode::shown_name(name, 200);
                for link in &guarded {
                    let who = link.label();
                    if owner != Some(who.as_str()) {
                        return Err(WireError::new(
                            crate::remote_control::error::NOT_ALLOWED,
                            format!(
                                "{who} may run only its own hooks: {shown} is {}'s",
                                owner.map_or_else(
                                    || "the owner".to_owned(),
                                    |o| crate::unicode::shown_name(o, 200).to_string()
                                )
                            ),
                        )
                        .into());
                    }
                }
                Ok(())
            }
            RequestKind::Provide { service } => {
                let shown = crate::unicode::shown_name(service, 200);
                for link in &guarded {
                    let who = link.label();
                    let own = self.native_names_own(&who, service);
                    if let Some(decided) =
                        self.native_link(&who, crate::grants::GrantKind::Service, service, own)
                    {
                        decided?;
                        continue;
                    }
                    let Some(grantee) = link.grant_name() else {
                        return Err(denied(format!("{who} may not answer {shown}")));
                    };
                    let grant = Grant::new(grantee, crate::grants::GrantKind::Service, service);
                    if !self.grants().allows(&grant) {
                        return Err(Refusal {
                            error: WireError::new(
                                crate::grants::NOT_GRANTED,
                                format!(
                                    "{who} may not answer the service {shown}: the owner has \
                                     not allowed it (a service grant)"
                                ),
                            ),
                            ask: Some(grant),
                        });
                    }
                }
                Ok(())
            }
            RequestKind::RunByRemoteControlGrant { name } => {
                let granted = matches!(principal, Principal::RemoteControl(_))
                    && self.remote_control_command_granted(name);
                match granted {
                    true => Ok(()),
                    false => Err(denied(format!(
                        "{} holds no grant to run {}",
                        principal.label(),
                        crate::unicode::shown_name(name, 80)
                    ))),
                }
            }
        }
    }

    /// A link of a request's chain that is a native package (decision 0187,
    /// spec/packages/model.md R21): `None` when `who` is not one; else allowed when the
    /// cell is its `own` or its manifest declares a power of `kind` for `name` (granted by
    /// the build, owner-only cells included, as the owner built it in), refused otherwise
    /// with the power it lacks. Noted in `EDOM_POWER_LOG` either way.
    fn native_link(
        &self,
        who: &str,
        kind: crate::grants::GrantKind,
        name: &str,
        own: bool,
    ) -> Option<Decision> {
        if !self.is_native_package(who) {
            return None;
        }
        if own {
            return Some(Ok(()));
        }
        let grant = Grant::new(who, kind, name);
        let power = crate::package::Power::Grant(kind, name.to_owned()).written();
        if self.grants().built_allows(&grant) {
            crate::package::powers::note(who, kind.as_str(), name, true);
            return Some(Ok(()));
        }
        crate::package::powers::note(who, kind.as_str(), name, false);
        let error = WireError::new(
            crate::remote_control::error::NOT_ALLOWED,
            format!(
                "{who} may not {}: its manifest does not declare {power}",
                kind.wants(&crate::unicode::shown_name(name, 200))
            ),
        );
        Some(Err(error.into()))
    }

    /// Whether `name` (a hook's or a service's) is native package `who`'s own or one of a
    /// package its manifest depends on: named after it (spec/packages/model.md R8), the
    /// Rust-to-Rust events and services between crates (design §8.5).
    pub(crate) fn native_names_own(&self, who: &str, name: &str) -> bool {
        let named = |package: &str| {
            name.strip_prefix(package)
                .is_some_and(|rest| rest.starts_with('-'))
        };
        named(who)
            || self
                .package_manifest(who)
                .is_some_and(|m| m.depends.iter().any(|dep| named(dep)))
    }

    /// The request served now, with the native package whose code runs now as a link of
    /// its chain (decision 0187): what a native package's calls, advice, hooks and
    /// services are decided as.
    pub(crate) fn native_request(&self) -> Request {
        let mut request = self.request();
        if let Some(package) = self.native_package_now() {
            if request.principal.grant_name() != Some(package)
                && !request.chain.iter().any(|link| link == package)
            {
                request.chain.push(package.to_owned());
            }
        }
        request
    }

    /// [`Editor::decide`] for the request served now, with the native package whose code
    /// runs now in its chain ([`Editor::native_request`]).
    pub(crate) fn decide_native(&mut self, kind: RequestKind<'_>) -> Decision {
        let request = self.native_request();
        self.decide(&request, kind)
    }

    /// [`Editor::decide`] for the request served now.
    pub(crate) fn decide_now(&mut self, kind: RequestKind<'_>) -> Decision {
        let request = self.request();
        self.decide(&request, kind)
    }

    /// Whether the request served now may do `kind`, asking nobody: for the read-only
    /// kinds, whose decisions change nothing.
    pub(crate) fn allowed_now(&mut self, kind: RequestKind<'_>) -> bool {
        self.decide_now(kind).is_ok()
    }
}
