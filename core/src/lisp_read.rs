//! Prompts Lisp waits on (decisions 0075, 0094, 0095): Emacs's `read-from-minibuffer`,
//! `completing-read`, `y-or-n-p`, `read-passwd`, `read-file-name` and `read-char`, which
//! return the answer to the code that asked.
//!
//! Lisp asks with protocol 14's `read-from-minibuffer`, from a command or (protocol 15) from
//! code that runs outside one: a hook function, a process callback, an init file. The core
//! opens the prompt as any other and goes on handling keys: the code waits in the runtime,
//! not here (invariant 5). When the owner answers, the answer is queued for the host, which
//! replies to the request, and the code goes on. A prompt left without an answer (`C-g`,
//! `ESC`, or anything else that closes it) answers with the error kind [`QUIT`], which the
//! runtime signals as Emacs's `quit`. When the command is gone before the owner answers, the
//! host takes the prompt back ([`Editor::lisp_read_withdraw`]).
//!
//! A read has a kind ([`ReadKind`]): plain text, `y-or-n` (`y` and `n` answer at once),
//! `secret` (a password: drawn as bullets, kept in no history, blanked from the log),
//! `file` and `directory` (completed as paths, answered with an absolute path, a missing
//! one refused when a match is required) and `char` (the first character typed answers).
//!
//! One prompt is open at a time, as Emacs's minibuffer without recursive minibuffers: a
//! read while another prompt is open is refused with `minibuffer-active`.

use std::path::{Path, PathBuf};

use edom_protocol::{BufferId, Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::files::PathCompletion;
use crate::fs::FileKind;
use crate::here;
use crate::minibuffer::{Candidate, Category, Prompt, BAD_INPUT, NO_MINIBUFFER};

/// Error kind: the prompt was left without an answer (Emacs's `quit`).
pub const QUIT: &str = "quit";

/// The keymap layer on in a `y-or-n-p` prompt: `y` and `n` answer at once.
pub const Y_OR_N_P_MAP: &str = "y-or-n-p-map";

/// The most candidates a prompt from Lisp takes (spec/input/minibuffer.md#R78).
pub const CANDIDATES_MAX: usize = 100_000;
/// The most characters a candidate's text keeps (R78).
pub const CANDIDATE_TEXT_MAX: usize = 4096;
/// The most characters an annotation keeps (R78).
pub const ANNOTATION_MAX: usize = 200;
/// The most characters a prompt's text keeps (R78).
pub const PROMPT_TEXT_MAX: usize = 500;

/// `text` as a prompt or an annotation is drawn (R79): without control characters (but
/// tab) and bidirectional controls, at most `max` characters. Candidates keep their text,
/// which is the answer.
pub(crate) fn shown_text(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| {
            !(c.is_control() && *c != '\t')
                && !matches!(
                    c,
                    '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
                )
        })
        .take(max)
        .collect()
}

/// What Lisp asks (the fields of protocol 14's `read-from-minibuffer`, and 15's).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LispRead {
    pub prompt: String,
    pub initial: String,
    pub candidates: Vec<(String, Option<String>)>,
    pub require_match: bool,
    pub history: Option<String>,
    pub category: Option<String>,
    /// `y-or-n`, `secret`, `file`, `directory` or `char` ([`ReadKind`]); plain without one.
    pub kind: Option<String>,
    /// For a file or directory: the directory a relative name is in. Without one, the
    /// default directory of the buffer keys act on.
    pub dir: Option<String>,
    /// For a file or directory: the answer when the input is left as it started.
    pub default: Option<String>,
}

/// The kind of a file prompt whose pick may also be written (grants-trust R58); `file`
/// grants a pick to read only.
pub const FILE_FOR_WRITING: &str = "file-for-writing";

/// How a prompt reads (protocol 15's `kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadKind {
    /// Any text, completed against the candidates if there are any.
    Plain,
    /// `y-or-n-p`: `y` and `n` answer at once.
    YesOrNo,
    /// `read-passwd`: the input is drawn as bullets, kept in no history, only the owner's
    /// key accepts it, and the log's record of the typing is blanked when it closes.
    Secret,
    /// `read-file-name` (`directory`: `read-directory-name`): completed as a path,
    /// answered with an absolute path. `write`: the file the owner picks may be written by
    /// the package that asked (`file-for-writing`).
    File { directory: bool, write: bool },
    /// `read-char`: the first character typed answers; `RET` answers the empty string.
    Char,
}

impl ReadKind {
    fn parse(kind: Option<&str>) -> Result<ReadKind, WireError> {
        Ok(match kind {
            None => ReadKind::Plain,
            Some("y-or-n") => ReadKind::YesOrNo,
            Some("secret") => ReadKind::Secret,
            Some("file") => ReadKind::File {
                directory: false,
                write: false,
            },
            Some(FILE_FOR_WRITING) => ReadKind::File {
                directory: false,
                write: true,
            },
            Some("directory") => ReadKind::File {
                directory: true,
                write: false,
            },
            Some("char") => ReadKind::Char,
            Some(other) => {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!(
                        "read-from-minibuffer reads plain, y-or-n, secret, file, \
                         file-for-writing, directory or char, not {other}"
                    ),
                ))
            }
        })
    }
}

/// The prompt open for Lisp, if one is, and the answers the host has not sent yet.
#[derive(Default)]
pub(crate) struct LispReads {
    /// The request the open prompt answers, the prompt's serial, and how it reads.
    open: Option<(u64, u64, ReadKind)>,
    answers: Vec<(u64, Result<String, WireError>)>,
    /// The principal whose key accepted the prompt whose action runs now.
    pub(crate) accepted_by: Option<crate::principal::Principal>,
}

/// The categories a Lisp prompt may name: those whose candidates are names alone.
fn category(name: &str) -> Option<Category> {
    Some(match name {
        "command" => Category::Commands,
        "variable" => Category::Variables,
        "package" => Category::Packages,
        "theme" => Category::Themes,
        "workspace" => Category::Workspaces,
        "buffer" => Category::Buffers,
        "bookmark" => Category::Bookmarks,
        "project" => Category::Projects,
        _ => return None,
    })
}

/// What a file prompt reads: where relative names are, the input it starts with, and its
/// answer when that is left as it is.
#[derive(Debug, Clone)]
struct FileRead {
    dir: PathBuf,
    initial: String,
    default: Option<PathBuf>,
    directory: bool,
    /// The package whose prompt it is, and whether the file it is answered with may be
    /// written by it: a pick the owner makes grants it that file (grants-trust R58).
    picker: Option<String>,
    write: bool,
    /// When the prompt opened: a key read sooner than the question delay after was typed
    /// for something else, and picks nothing.
    opened: std::time::Instant,
}

impl Editor {
    /// Open a prompt whose answer goes to Lisp request `request`. Fails with
    /// `minibuffer-active` when a prompt is open already.
    pub fn lisp_read(&mut self, request: u64, read: LispRead) -> Result<(), WireError> {
        let kind = ReadKind::parse(read.kind.as_deref())?;
        // Bounds on what the runtime asks with (spec/input/minibuffer.md#R78, R79).
        if read.candidates.len() > CANDIDATES_MAX {
            return Err(WireError::new(
                BAD_INPUT,
                format!("a prompt takes at most {CANDIDATES_MAX} candidates"),
            ));
        }
        let mut read = read;
        read.prompt = shown_text(&read.prompt, PROMPT_TEXT_MAX);
        // A secret a principal other than the owner reads is a question only the owner
        // answers, so it records no opener for `prompt` to label it by: it says here whose
        // it is, so no package asks for the owner's password as if edom asked
        // (spec/lisp/control-library.md#R125), and counts against its prompts (R36).
        if let (true, Some(who)) = (
            matches!(kind, ReadKind::Secret),
            self.principal().guarded_name(),
        ) {
            if self.minibuffer().is_none() {
                self.decide_now(crate::principal::RequestKind::OpenPrompt)?;
            }
            read.prompt = format!("[{}] {}", crate::unicode::shown_name(&who, 80), read.prompt);
        }
        for (text, note) in &mut read.candidates {
            if text.chars().count() > CANDIDATE_TEXT_MAX {
                *text = text.chars().take(CANDIDATE_TEXT_MAX).collect();
            }
            if let Some(note) = note {
                *note = shown_text(note, ANNOTATION_MAX);
            }
        }
        let category = match read.category.as_deref() {
            None => None,
            Some(name) => Some(category(name).ok_or_else(|| {
                WireError::new(
                    BAD_INPUT,
                    format!(
                        "a prompt's category is command, variable, package, theme, workspace, \
                         buffer, bookmark or project, not {name}"
                    ),
                )
            })?),
        };
        let prompt = match kind {
            ReadKind::File { directory, write } => {
                let mut file = self.file_read(&read, directory);
                file.write = write;
                file.picker = match self.principal() {
                    crate::principal::Principal::Package(name) => Some(name.clone()),
                    _ => None,
                };
                // What a pick grants is said after the package's label, whatever its own
                // text says (grants-trust R59).
                if file.picker.is_some() && !directory {
                    let mut shown = self.abbreviate_path(&file.dir);
                    if !shown.ends_with('/') {
                        shown.push('/');
                    }
                    let what = if write {
                        "to read and write"
                    } else {
                        "to read"
                    };
                    read.prompt =
                        format!("(gets the file you pick in {shown} {what}) {}", read.prompt);
                }
                self.file_prompt(request, read.clone(), file)
            }
            _ => {
                let candidates = read
                    .candidates
                    .iter()
                    .cloned()
                    .map(|(text, note)| match note {
                        Some(note) => Candidate::annotated(text, note),
                        None => Candidate::new(text),
                    })
                    .collect();
                let mut prompt = Prompt::call(read.prompt.clone(), move |ed, answer| {
                    ed.lisp_answer(request, Ok(answer.to_owned()));
                    Ok(crate::minibuffer::AfterPrompt::Done)
                })
                .candidates(candidates)
                .require_match(read.require_match)
                .initial_input(read.initial.clone())
                .keep_order();
                // Its order is kept, after what was picked last from its category or its
                // history when it has candidates and names either, as vertico sorts
                // completing-read (decision 0200). A y-or-n question has neither.
                let picks = category
                    .as_ref()
                    .and_then(Category::picks_list)
                    .map(str::to_owned)
                    .or_else(|| read.history.as_ref().map(|h| format!("history:{h}")))
                    .filter(|_| !read.candidates.is_empty());
                if let Some(list) = picks {
                    prompt = prompt.sorted_by_use(list);
                }
                if let Some(history) = read.history.clone() {
                    prompt = prompt.history(history);
                }
                if let Some(category) = category {
                    prompt = prompt.category(category);
                }
                match kind {
                    ReadKind::YesOrNo => prompt.layer(Y_OR_N_P_MAP),
                    // Last, so that no history is kept whatever was asked.
                    ReadKind::Secret => prompt.secret(),
                    _ => prompt,
                }
            }
        };
        self.prompt(prompt)?;
        let serial = self.minibuffer().map_or(0, |active| active.serial());
        self.lisp_reads.open = Some((request, serial, kind));
        Ok(())
    }

    /// Where a file prompt for `read` reads from.
    fn file_read(&self, read: &LispRead, directory: bool) -> FileRead {
        let here = self.default_directory(self.main_buffer());
        let dir = match read.dir.as_deref() {
            Some(dir) if !dir.is_empty() => self.expand_path(dir, &here),
            _ => here,
        };
        let mut shown = self.abbreviate_path(&dir);
        if !shown.ends_with('/') {
            shown.push('/');
        }
        // Emacs's INITIAL is a name in DIR, put after it.
        let initial = format!("{shown}{}", read.initial);
        let default = read
            .default
            .as_deref()
            .filter(|d| !d.is_empty())
            .map(|d| self.expand_path(d, &dir));
        FileRead {
            dir,
            initial,
            default,
            directory,
            picker: None,
            write: false,
            opened: std::time::Instant::now(),
        }
    }

    /// The prompt of a file read: path completion from `file.dir`; the answer an absolute
    /// path, `file.default` when the input is left as it started, and asked again ("[No
    /// match]") when a match is required and there is no such file or directory.
    fn file_prompt(&self, request: u64, read: LispRead, file: FileRead) -> Prompt {
        let dir = file.dir.clone();
        let initial = file.initial.clone();
        let history = read.history.clone();
        let mut prompt = Prompt::call(read.prompt.clone(), move |ed, answer| {
            // The default is answered when the input is left as it started, as Emacs does,
            // but it was never in the input: it grants nothing (grants-trust R59).
            let (path, shown) = match (&file.default, answer == file.initial) {
                (Some(default), true) => (default.clone(), false),
                _ => (ed.expand_path(answer, &file.dir), true),
            };
            if read.require_match && !ed.file_read_matches(&path, file.directory) {
                ed.set_message("[No match]");
                let again = LispRead {
                    initial: String::new(),
                    ..read.clone()
                };
                let mut file = file.clone();
                file.initial = answer.to_owned();
                // Asked again, RET on the same text is that text, never the default.
                file.default = None;
                let prompt = ed.file_prompt(request, again, file);
                if ed.prompt(prompt).is_ok() {
                    let serial = ed.minibuffer().map_or(0, |active| active.serial());
                    ed.lisp_reads.open = Some((
                        request,
                        serial,
                        ReadKind::File {
                            directory: file_directory(&read),
                            write: read.kind.as_deref() == Some(FILE_FOR_WRITING),
                        },
                    ));
                    return Ok(crate::minibuffer::AfterPrompt::Done);
                }
            }
            if shown {
                ed.pick_file(&file, &path);
            }
            ed.lisp_answer(request, Ok(path_text(&path)));
            Ok(crate::minibuffer::AfterPrompt::Done)
        })
        .keep_order()
        .completion(PathCompletion { dir: dir.clone() })
        .initial_input(initial)
        .category(Category::Files { dir });
        if let Some(history) = history {
            prompt = prompt.history(history);
        }
        prompt
    }

    /// The powerbox (spec/security/grants-trust.md#R58): a file the owner picked in a
    /// package's file prompt, by a key, click or menu of his read at least the question
    /// delay after the prompt opened, is granted to that package for this session, to read,
    /// and to write if the prompt asked so, with no question; `list-grants` shows it and
    /// `revoke-grant` takes it back. Nothing for a directory prompt, the package's own
    /// acceptance, a key read again or typed ahead.
    fn pick_file(&mut self, file: &FileRead, path: &Path) {
        let Some(package) = &file.picker else {
            return;
        };
        let read_at = self
            .lisp_reads
            .accepted_by
            .as_ref()
            .filter(|p| p.is_owner_at_front_end())
            .and_then(|p| p.owner_proof())
            .and_then(|proof| proof.read_at());
        let Some(read_at) = read_at else {
            return;
        };
        if file.directory || read_at < file.opened + self.question_delay {
            return;
        }
        // As the broker compares it: links resolved, a file not there yet by its directory.
        let real = match self.broker.files().canonicalize(path) {
            Ok(real) => real,
            Err(_) => match (path.parent(), path.file_name()) {
                (Some(dir), Some(name)) => match self.broker.files().canonicalize(dir) {
                    Ok(dir) => dir.join(name),
                    Err(_) => return,
                },
                _ => return,
            },
        };
        if self
            .broker
            .files()
            .metadata(&real)
            .is_ok_and(|m| m.kind == FileKind::Dir)
        {
            return;
        }
        self.grants().pick(package, &real, file.write);
        let what = if file.write { "read and write" } else { "read" };
        self.set_message(format!(
            "{} may {what} {} (you picked it; revoke-grant)",
            crate::unicode::shown_name(package, 200),
            self.abbreviate_path(&real)
        ));
    }

    /// Whether `path` is there for a read that requires a match: a directory for
    /// `read-directory-name`, anything for `read-file-name`.
    fn file_read_matches(&self, path: &Path, directory: bool) -> bool {
        match self.broker.files().metadata(path) {
            Ok(metadata) => !directory || metadata.kind == FileKind::Dir,
            Err(_) => false,
        }
    }

    fn lisp_answer(&mut self, request: u64, answer: Result<String, WireError>) {
        if self
            .lisp_reads
            .open
            .is_some_and(|(open, _, _)| open == request)
        {
            self.lisp_reads.open = None;
        }
        self.lisp_reads.answers.push((request, answer));
    }

    /// The answers to Lisp's prompts since the last call, oldest first: what the host
    /// replies to the requests with.
    pub fn take_lisp_answers(&mut self) -> Vec<(u64, Result<String, WireError>)> {
        std::mem::take(&mut self.lisp_reads.answers)
    }

    /// Whether a prompt for a Lisp command is open.
    pub fn lisp_read_open(&self) -> Option<u64> {
        self.lisp_reads.open.map(|(request, _, _)| request)
    }

    /// The command that asked `request` is gone: close its prompt if it is still open. No
    /// answer is queued.
    pub fn lisp_read_withdraw(&mut self, request: u64) {
        let Some((open, serial, _)) = self.lisp_reads.open else {
            return;
        };
        if open != request {
            return;
        }
        self.lisp_reads.open = None;
        if self
            .minibuffer()
            .is_some_and(|active| active.serial() == serial)
        {
            self.abort_prompt();
        }
    }

    /// After every command: a Lisp prompt that closed without being accepted answers
    /// [`QUIT`], as Emacs signals `quit` in the command that read. A `read-char` prompt
    /// with a character typed is answered with it.
    pub(crate) fn lisp_read_after_command(&mut self) {
        let Some((request, serial, kind)) = self.lisp_reads.open else {
            return;
        };
        if self.minibuffer.accepted.is_some() {
            // Accepted: its answer is given next.
            return;
        }
        if let Some(active) = self.minibuffer().filter(|active| active.serial() == serial) {
            if kind == ReadKind::Char {
                if let Some(c) = active.input_text().chars().next() {
                    self.minibuffer_accept(c.to_string());
                }
            }
            return;
        }
        self.lisp_answer(request, Err(WireError::new(QUIT, "Quit")));
    }

    /// `reload-init`: the runtime that asked is gone.
    /// The runtime whose requests are numbered from `first` up has ended (the sandboxed
    /// one, spec/security/broker.md#R65): its open prompt is withdrawn and the answers it
    /// would have been sent are dropped; another runtime's prompt stays open.
    pub fn lisp_reads_gone_from(&mut self, first: u64) {
        self.lisp_reads_gone_between(first, u64::MAX);
    }

    /// The runtime whose requests are numbered from `first` up to below `end` has ended
    /// (the sandbox's while remote control's eval runtime runs, or that one,
    /// spec/security/principals.md#R71): only its prompt and answers go.
    pub fn lisp_reads_gone_between(&mut self, first: u64, end: u64) {
        let ours = |request: u64| request >= first && request < end;
        if let Some((request, _, _)) = self.lisp_reads.open {
            if ours(request) {
                self.lisp_read_withdraw(request);
            }
        }
        self.lisp_reads
            .answers
            .retain(|(request, _)| !ours(*request));
    }

    /// The runtime whose requests are numbered below `end` has ended (the owner's, while
    /// the sandbox runs, spec/security/broker.md#R73): its open prompt is withdrawn and its
    /// answers dropped; the other runtime's prompt and answers stay.
    pub fn lisp_reads_gone_below(&mut self, end: u64) {
        if let Some((request, _, _)) = self.lisp_reads.open {
            if request < end {
                self.lisp_read_withdraw(request);
            }
        }
        self.lisp_reads
            .answers
            .retain(|(request, _)| *request >= end);
    }

    pub(crate) fn forget_lisp_reads(&mut self) {
        if let Some((request, _, _)) = self.lisp_reads.open {
            self.lisp_read_withdraw(request);
        }
        self.lisp_reads.answers.clear();
    }
}

/// `y-or-n-p`'s keys: `y` and `n` answer at once (Emacs 29's `y-or-n-p-map`).
fn answer_with(ed: &mut Editor, answer: &str, buffer: BufferId) -> Result<(), WireError> {
    let Some(active) = ed.minibuffer() else {
        return Err(WireError::new(NO_MINIBUFFER, "No prompt is active"));
    };
    if active.buffer() != buffer {
        return Err(WireError::new(NO_MINIBUFFER, "Not in the minibuffer"));
    }
    ed.minibuffer_accept(answer.to_owned());
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_layer(Y_OR_N_P_MAP, crate::minibuffer::MINIBUFFER_PRECEDENCE + 1);
    for (name, answer, keys) in [
        (
            "y-or-n-p-insert-y",
            "y",
            [(Y_OR_N_P_MAP, "y"), (Y_OR_N_P_MAP, "Y")],
        ),
        (
            "y-or-n-p-insert-n",
            "n",
            [(Y_OR_N_P_MAP, "n"), (Y_OR_N_P_MAP, "N")],
        ),
    ] {
        let doc = format!("Answer the y-or-n-p question being asked with {answer}.");
        ed.define_command(
            Command::new(name, Effect::Local, doc, here!())
                .keys(&keys)
                .run(move |ed, inv| answer_with(ed, answer, inv.buffer)),
        );
    }
}

/// Whether `read` asks for a directory.
fn file_directory(read: &LispRead) -> bool {
    read.kind.as_deref() == Some("directory")
}

/// A path as a file prompt answers it.
fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
