//! What the control Lisp's library runs in the core for the shared machinery (decision
//! 0191, spec/lisp/control-library.md R132 to R146): builds into a process buffer (S3,
//! `compilation-start`), location lists and the core's `next-error` (S4) with a list buffer
//! whose `RET` visits a line's location (`compilation-mode`, `compile-goto-error`), a
//! buffer's file-local variables (`hack-local-variables`), and the small questions a
//! package asks of the editor: a buffer's file, whether it is modified, the buffer that
//! visits a file, a file's true name, a directory's project, where a program is (`executable-find`), trust, showing a buffer
//! beside, a PDF's forward search.
//!
//! Each is a native command the library runs with `run-command`, answering a value
//! (decision 0184). A guarded package runs them ([`LIBRARY_COMMANDS`]): each holds it to
//! its own runs, lists and buffers, and `find-file-noselect` to the files the owner granted
//! it, as `find-file` is ([`crate::principal`]'s file commands). A run's end reaches the Lisp
//! function that asked as a run of the event [`COMPILATION_EXIT_EVENT`] for that function's
//! handler only, as a timer's does (decision 0139): nothing on the editor's thread waits
//! for Lisp (invariant 5).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::{Command, Invocation};
use crate::compile::{Compile, Streams};
use crate::diagnostics::Severity;
use crate::editor::Editor;
use crate::here;
use crate::locations::{Location, Place};
use crate::minibuffer::{Candidate, BAD_INPUT};
use crate::process::{Principal as ProcessPrincipal, ProcessCommand, ProcessErrorKind};

/// The event a run's end is sent to the Lisp as: one handler of it, the function the
/// library subscribed for that run (Emacs's internal name for what ends a compilation).
pub const COMPILATION_EXIT_EVENT: &str = "compilation-handle-exit";

/// The major mode of location list buffers: Emacs's, whose `RET` is `compile-goto-error`.
pub const COMPILATION_MODE: &str = "compilation-mode";
/// Its keymap.
pub const COMPILATION_MODE_MAP: &str = "compilation-mode-map";

/// The commands of this module, which a guarded package may run: each holds it to its own
/// (spec/lisp/control-library.md R146).
pub(crate) const LIBRARY_COMMANDS: &[&str] = &[
    "compilation-run",
    "compilation-kill",
    "compilation-show",
    "compilation-output",
    "next-error-set-locations",
    "next-error-clear-locations",
    "next-error-locations-p",
    "next-error-next-location",
    "next-error-goto-location",
    "next-error-list-buffer",
    "file-local-variables-alist",
    "buffer-file-name",
    "buffer-modified-p",
    "get-file-buffer",
    "project-current",
    "trusted-or-ask",
    "display-buffer",
    "pdf-sync-forward",
    "file-truename",
    "executable-find",
    "compile-goto-error",
    "minibuffer-contents",
    "minibuffer-set-candidates",
];

/// The most runs a principal other than the owner has at once.
pub const RUNS_PER_PRINCIPAL_MAX: usize = 8;
/// The longest a run may be given, in seconds: a day.
pub const RUN_SECONDS_MAX: i64 = 24 * 3600;
/// The most locations one list keeps.
pub const LOCATIONS_MAX: usize = 10_000;
/// The most candidates the Lisp gives a prompt at once while it is open.
pub const LIVE_CANDIDATES_MAX: usize = 1_000;
/// The longest message of a location, in characters.
pub const LOCATION_MESSAGE_MAX: usize = 2_000;
/// The most lines of a location list buffer.
pub const LIST_LINES_MAX: usize = 10_000;

/// Who started each run of the Lisp's, and the buffers the location lists were written to.
#[derive(Default)]
pub(crate) struct LispLibrary {
    /// Run name -> the principal other than the owner that started it (`None`: the owner).
    runs: HashMap<String, Option<String>>,
    /// List buffer -> its owner's list and the location of each of its lines.
    lists: HashMap<BufferId, (String, Vec<Option<usize>>)>,
}

fn bad(message: impl Into<String>) -> WireError {
    WireError::new(BAD_INPUT, message)
}

fn denied(message: impl Into<String>) -> WireError {
    WireError::new(edom_protocol::error_kind::EFFECT_DENIED, message)
}

fn arg(inv: &Invocation, n: usize) -> Option<&Value> {
    inv.args
        .get(n)
        .filter(|v| !v.is_nil() && **v != Value::Bool(false))
}

fn str_arg<'a>(inv: &'a Invocation, n: usize, what: &str) -> Result<&'a str, WireError> {
    match inv.args.get(n) {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(bad(format!("{}: {what} is a string", inv.command))),
    }
}

fn path_arg(inv: &Invocation, n: usize, what: &str) -> Result<PathBuf, WireError> {
    let path = PathBuf::from(str_arg(inv, n, what)?);
    if !path.is_absolute() {
        return Err(bad(format!(
            "{}: {what} is an absolute file name",
            inv.command
        )));
    }
    Ok(path)
}

fn buffer_arg(ed: &Editor, inv: &Invocation, n: usize) -> Result<BufferId, WireError> {
    match arg(inv, n) {
        None => Ok(inv.buffer),
        Some(Value::Int(id)) => {
            let id = u64::try_from(*id).map_err(|_| bad("no such buffer"))?;
            ed.buf(id)?;
            Ok(id)
        }
        Some(Value::Str(name)) => ed
            .find_buffer(name)
            .ok_or_else(|| bad(format!("{}: no buffer named {name}", inv.command))),
        Some(other) => Err(bad(format!(
            "{}: a buffer is an id or a name, not {other:?}",
            inv.command
        ))),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    !matches!(value, None | Some(Value::Bool(false))) && !value.is_some_and(Value::is_nil)
}

fn int(n: usize) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

fn path_value(path: &Path) -> Value {
    Value::Str(path.to_string_lossy().into_owned())
}

/// A file-local value as the library reads it back: `("sym" NAME)`, `("str" TEXT)`,
/// `("int" N)`, `("char" N)`, `("list" ITEM ...)`, `("dotted" TAIL ITEM ...)`,
/// `("vector" ITEM ...)`.
fn tagged(sexp: &crate::elisp_data::Sexp) -> Value {
    use crate::elisp_data::Sexp;
    let tag = |t: &str, rest: Vec<Value>| {
        let mut items = vec![Value::Str(t.to_owned())];
        items.extend(rest);
        Value::List(items)
    };
    match sexp {
        Sexp::Sym(s) => tag("sym", vec![Value::Str(s.clone())]),
        Sexp::Str(s) => tag("str", vec![Value::Str(s.clone())]),
        Sexp::Int(n) => tag("int", vec![Value::Int(*n)]),
        Sexp::Char(c) => tag("char", vec![Value::Int(i64::from(u32::from(*c)))]),
        Sexp::List(items, None) => tag("list", items.iter().map(tagged).collect()),
        Sexp::List(items, Some(tail)) => {
            let mut rest = vec![tagged(tail)];
            rest.extend(items.iter().map(tagged));
            tag("dotted", rest)
        }
        Sexp::Vector(items) => tag("vector", items.iter().map(tagged).collect()),
    }
}

impl Editor {
    /// The principal other than the owner whose code runs now, if one does.
    fn library_guarded(&self) -> Option<String> {
        self.principal().guarded_name()
    }

    /// The list a request names: a guarded principal's own, whatever it names; else the
    /// name the library sends (its package).
    fn library_owner(&self, inv: &Invocation, n: usize) -> Result<String, WireError> {
        if let Some(guarded) = self.library_guarded() {
            return Ok(guarded);
        }
        Ok(str_arg(inv, n, "OWNER")?.to_owned())
    }

    /// Whether `name`'s run, if there is one, is the asking principal's.
    fn run_is_askers(&self, name: &str) -> bool {
        let asker = self.library_guarded();
        match self.lisp_library.runs.get(name) {
            Some(starter) => asker.is_none() || *starter == asker,
            // A run of the core's or a native package's is no package's to touch; the
            // owner's code may.
            None => asker.is_none() || !self.compilation_known(name),
        }
    }

    /// `compilation-run`: NAME PROGRAM ARGS DIR CODE-FROM TIMEOUT CAP PROGRESS SHOW STREAMS
    /// HANDLER.
    fn library_compilation_run(&mut self, inv: &Invocation) -> Result<Value, WireError> {
        let name = str_arg(inv, 0, "NAME")?.to_owned();
        if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
            return Err(bad("compilation-start: NAME is a buffer's name"));
        }
        let program = str_arg(inv, 1, "PROGRAM")?.to_owned();
        let args: Vec<String> = match inv.args.get(2) {
            Some(Value::List(items)) => items
                .iter()
                .map(|a| match a {
                    Value::Str(s) => Ok(s.clone()),
                    _ => Err(bad("compilation-start: ARGS are strings")),
                })
                .collect::<Result<_, _>>()?,
            _ => return Err(bad("compilation-start: ARGS is a list of strings")),
        };
        let dir = match arg(inv, 3) {
            Some(_) => Some(path_arg(inv, 3, "DIRECTORY")?),
            None => None,
        };
        let code_from = match arg(inv, 4) {
            Some(_) => Some(path_arg(inv, 4, "CODE-FROM")?),
            None => None,
        };
        let deadline = match arg(inv, 5) {
            Some(Value::Int(secs)) if *secs > 0 => Some(Duration::from_secs(
                u64::try_from((*secs).min(RUN_SECONDS_MAX)).unwrap_or(0),
            )),
            Some(_) => return Err(bad("compilation-start: TIMEOUT is seconds, more than 0")),
            None => None,
        };
        let cap = match arg(inv, 6) {
            Some(Value::Int(n)) if *n > 0 => usize::try_from(*n)
                .unwrap_or(usize::MAX)
                .min(crate::compile::DEFAULT_COMPILE_CAP),
            Some(_) => return Err(bad("compilation-start: CAP is characters, more than 0")),
            None => crate::compile::DEFAULT_COMPILE_CAP,
        };
        let progress = match arg(inv, 7) {
            Some(Value::Str(s)) => Some(crate::unicode::shown_name(s, 200)),
            _ => None,
        };
        let show = truthy(inv.args.get(8));
        let streams = match arg(inv, 9) {
            Some(Value::Str(s)) if s == "output-then-error" => Streams::OutputThenError,
            Some(Value::Str(s)) if s == "merged" => Streams::Merged,
            None => Streams::Merged,
            Some(other) => {
                return Err(bad(format!(
                    "compilation-start: STREAMS is merged or output-then-error, not {other:?}"
                )))
            }
        };
        let handler = match arg(inv, 10) {
            Some(Value::Int(h)) => Some(*h),
            None => None,
            Some(_) => return Err(bad("compilation-start: HANDLER is the runtime's handler")),
        };
        let starter = self.library_guarded();
        if let Some(h) = handler {
            if self.handler_is_starters(h, starter.as_deref()) == Some(false) {
                return Err(denied(format!(
                    "{} may not end a run with handler {h}: it is not its own function",
                    starter.as_deref().unwrap_or_default()
                )));
            }
        }
        if !self.run_is_askers(&name) {
            return Err(denied(format!(
                "{} may not start a run named {name}: another's runs there",
                starter.as_deref().unwrap_or_default()
            )));
        }
        if let Some(principal) = &starter {
            let running = self
                .lisp_library
                .runs
                .iter()
                .filter(|(n, s)| s.as_ref() == Some(principal) && **n != name)
                .filter(|(n, _)| self.compilation_running(n))
                .count();
            if running >= RUNS_PER_PRINCIPAL_MAX {
                return Err(denied(format!(
                    "{principal} has {RUNS_PER_PRINCIPAL_MAX} runs already"
                )));
            }
        }
        let mut command = ProcessCommand::new(&program).args(args);
        if let Some(dir) = &dir {
            command = command.dir(dir);
        }
        if let Some(code) = &code_from {
            command = command.runs_code_from(code);
        }
        if let Some(p) = &starter {
            // The choke point learns what trusted-code-packages says now.
            self.package_runs_code_anywhere(p);
        }
        let principal = match &starter {
            Some(p) => ProcessPrincipal::lisp(p.clone(), None),
            None => ProcessPrincipal::Owner { command: None },
        };
        let mut run = Compile::new(name.clone(), command, principal);
        run.streams = streams;
        run.cap = cap;
        run.deadline = deadline;
        run.progress = progress;
        run.show = show;
        self.lisp_library.runs.insert(name.clone(), starter);
        self.compilation_start(
            run,
            |_| (),
            move |ed, end, ()| {
                let Some(handler) = handler else {
                    return;
                };
                let not_found = end
                    .failed
                    .as_ref()
                    .is_some_and(|e| e.kind == ProcessErrorKind::NotFound);
                let args = vec![
                    end.code
                        .map_or_else(Value::nil, |c| Value::Int(i64::from(c))),
                    Value::Bool(end.timed_out),
                    Value::Bool(end.cancelled),
                    end.failed
                        .as_ref()
                        .map_or_else(Value::nil, |e| Value::Str(e.message.clone())),
                    Value::Bool(not_found),
                ];
                ed.queue_lisp_call(COMPILATION_EXIT_EVENT.to_owned(), vec![handler], args);
            },
        )
        .map_err(|e| WireError::new(e.kind.clone(), e.message))?;
        Ok(Value::Bool(true))
    }

    /// Stop the runs the Lisp started for `principal` (a package disabled), or all of them
    /// (`None`: the runtime is gone).
    pub(crate) fn lisp_runs_stop(&mut self, principal: Option<&str>) {
        let names: Vec<String> = self
            .lisp_library
            .runs
            .iter()
            .filter(|(_, s)| principal.is_none() || s.as_deref() == principal)
            .map(|(n, _)| n.clone())
            .collect();
        for name in names {
            self.compilation_kill(&name);
            self.lisp_library.runs.remove(&name);
        }
        if principal.is_none() {
            self.lisp_library.lists.clear();
        }
    }

    /// The locations of a request: `(FILE LINE SEVERITY MESSAGE)` each.
    fn library_locations(items: &[Value]) -> Result<Vec<Location>, WireError> {
        if items.len() > LOCATIONS_MAX {
            return Err(bad(format!(
                "next-error-set-locations: at most {LOCATIONS_MAX} locations"
            )));
        }
        let usage = || bad("next-error-set-locations: a location is (FILE LINE SEVERITY MESSAGE)");
        items
            .iter()
            .map(|item| {
                let Value::List(parts) = item else {
                    return Err(usage());
                };
                let [file, line, severity, message] = parts.as_slice() else {
                    return Err(usage());
                };
                let line = match line {
                    Value::Int(n) => usize::try_from(*n).ok().filter(|n| *n > 0),
                    v if v.is_nil() || *v == Value::Bool(false) => None,
                    _ => return Err(usage()),
                };
                let place = match file {
                    Value::Str(f) if Path::new(f).is_absolute() => Some(Place::File {
                        path: PathBuf::from(f),
                        line,
                    }),
                    v if v.is_nil() || *v == Value::Bool(false) => None,
                    _ => return Err(usage()),
                };
                let severity = match severity {
                    Value::Str(s) if s == "error" => Severity::Error,
                    Value::Str(s) if s == "warning" => Severity::Warning,
                    Value::Str(s) if s == "info" => Severity::Info,
                    _ => return Err(usage()),
                };
                let Value::Str(message) = message else {
                    return Err(usage());
                };
                let message: String = message
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(LOCATION_MESSAGE_MAX)
                    .collect();
                Ok(Location {
                    place,
                    severity,
                    message,
                })
            })
            .collect()
    }

    /// `next-error-list-buffer`: OWNER NAME MODE LINES, each line `(TEXT INDEX)`.
    fn library_list_buffer(&mut self, inv: &Invocation) -> Result<Value, WireError> {
        let owner = self.library_owner(inv, 0)?;
        let name = str_arg(inv, 1, "NAME")?.to_owned();
        if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
            return Err(bad("next-error-list-buffer: NAME is a buffer's name"));
        }
        let mode = str_arg(inv, 2, "MODE")?.to_owned();
        if !self.mode_derives_from(&mode, COMPILATION_MODE) {
            return Err(bad(format!(
                "next-error-list-buffer: {mode} is not compilation-mode or a mode derived from it"
            )));
        }
        let Some(Value::List(lines)) = inv.args.get(3) else {
            return Err(bad(
                "next-error-list-buffer: LINES is a list of (TEXT INDEX)",
            ));
        };
        if lines.len() > LIST_LINES_MAX {
            return Err(bad(format!(
                "next-error-list-buffer: at most {LIST_LINES_MAX} lines"
            )));
        }
        let mut text = String::new();
        let mut indices = Vec::with_capacity(lines.len());
        for line in lines {
            let Value::List(parts) = line else {
                return Err(bad("next-error-list-buffer: a line is (TEXT INDEX)"));
            };
            let (Some(Value::Str(t)), index) = (parts.first(), parts.get(1)) else {
                return Err(bad("next-error-list-buffer: a line is (TEXT INDEX)"));
            };
            text.extend(
                t.chars()
                    .filter(|c| *c != '\n' && *c != '\r')
                    .take(LOCATION_MESSAGE_MAX),
            );
            text.push('\n');
            indices.push(match index {
                Some(Value::Int(n)) if *n >= 0 => usize::try_from(*n).ok(),
                _ => None,
            });
        }
        // Only a buffer this made for the same list is written again: never another's.
        let buffer = match self.find_buffer(&name) {
            Some(b) => match self.lisp_library.lists.get(&b) {
                Some((o, _)) if *o == owner => b,
                _ => {
                    return Err(denied(format!(
                        "next-error-list-buffer: {name} is another buffer, not a list of {owner}'s"
                    )))
                }
            },
            None => {
                let workspace = self.current_workspace();
                self.create_text_node(workspace, &name, "")
                    .unwrap_or_else(|_| self.create_buffer(&name))
            }
        };
        self.set_buffer_read_only(buffer, true)?;
        if self.major_mode(buffer) != Some(mode.as_str()) {
            self.set_major_mode(buffer, &mode)?;
        }
        self.replace_buffer_text(buffer, &text, 0);
        self.lisp_library.lists.insert(buffer, (owner, indices));
        Ok(int(usize::try_from(buffer).unwrap_or(usize::MAX)))
    }

    /// `compile-goto-error`: visit the location of point's line in a list buffer.
    fn compile_goto_error(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let line = {
            let leaf = self.buf(buffer)?;
            leaf.line_of(leaf.point())
        };
        let Some((owner, n)) = self
            .lisp_library
            .lists
            .get(&buffer)
            .and_then(|(owner, lines)| Some((owner.clone(), (*lines.get(line)?)?)))
        else {
            return Err(WireError::new(
                crate::locations::NEXT_ERROR,
                "No error on this line",
            ));
        };
        let Some(location) = self.locations(&owner).get(n).cloned() else {
            return Err(WireError::new(
                crate::locations::NEXT_ERROR,
                "No such error",
            ));
        };
        self.set_location_at(&owner, n);
        self.visit_location(&location)
    }

    /// The buffer that visits `path` (a PDF's buffer among them), if one does.
    fn library_file_buffer(&self, path: &Path) -> Option<BufferId> {
        self.buffers().into_iter().find(|b| {
            self.buffer_file(*b) == Some(path)
                || self
                    .pdf_info(*b)
                    .is_some_and(|info| info.source == crate::pdf::PdfSource::File(path.to_owned()))
        })
    }
}

fn run(ed: &mut Editor, inv: &Invocation, name: &str) -> Result<Value, WireError> {
    match name {
        "compilation-run" => ed.library_compilation_run(inv),
        "compilation-kill" => {
            let name = str_arg(inv, 0, "NAME")?;
            if !ed.run_is_askers(name) {
                return Err(denied(format!("{name} is another's run")));
            }
            Ok(Value::Bool(ed.compilation_kill(name)))
        }
        "compilation-show" => {
            let name = str_arg(inv, 0, "NAME")?.to_owned();
            if !ed.run_is_askers(&name) {
                return Err(denied(format!("{name} is another's run")));
            }
            let buffer = ed.compilation_show(&name)?;
            Ok(int(usize::try_from(buffer).unwrap_or(usize::MAX)))
        }
        "compilation-output" => {
            let name = str_arg(inv, 0, "NAME")?;
            if !ed.run_is_askers(name) {
                return Err(denied(format!("{name} is another's run")));
            }
            let text = ed.compilation_output(name).unwrap_or_default();
            Ok(Value::Str(text.to_owned()))
        }
        "next-error-set-locations" => {
            let owner = ed.library_owner(inv, 0)?;
            let Some(Value::List(items)) = inv.args.get(1) else {
                return Err(bad("next-error-set-locations: LOCATIONS is a list"));
            };
            let locations = Editor::library_locations(items)?;
            ed.set_locations(&owner, locations);
            Ok(Value::Bool(true))
        }
        "next-error-clear-locations" => {
            let owner = ed.library_owner(inv, 0)?;
            ed.clear_locations(&owner);
            Ok(Value::Bool(true))
        }
        "next-error-locations-p" => {
            let owner = ed.library_owner(inv, 0)?;
            Ok(Value::Bool(ed.has_locations(&owner)))
        }
        "next-error-next-location" => {
            let owner = ed.library_owner(inv, 0)?;
            let forward = !truthy(inv.args.get(1));
            match ed.next_location(&owner, forward) {
                Some((n, location)) => {
                    ed.visit_location(&location)?;
                    Ok(int(n))
                }
                None => Ok(Value::nil()),
            }
        }
        "next-error-goto-location" => {
            let owner = ed.library_owner(inv, 0)?;
            let n = match inv.args.get(1) {
                Some(Value::Int(n)) if *n >= 0 => usize::try_from(*n).unwrap_or(usize::MAX),
                _ => return Err(bad("next-error-goto-location: N is an index from 0")),
            };
            let Some(location) = ed.locations(&owner).get(n).cloned() else {
                return Err(WireError::new(
                    crate::locations::NEXT_ERROR,
                    "No such error",
                ));
            };
            ed.set_location_at(&owner, n);
            ed.visit_location(&location)?;
            Ok(Value::Bool(true))
        }
        "next-error-list-buffer" => ed.library_list_buffer(inv),
        "file-local-variables-alist" => {
            let buffer = buffer_arg(ed, inv, 0)?;
            let text = ed.buf(buffer)?.text();
            let vars = crate::file_local::file_local_variables(&text);
            Ok(Value::List(
                vars.iter()
                    .map(|(name, v)| Value::List(vec![Value::Str(name.clone()), tagged(v)]))
                    .collect(),
            ))
        }
        "buffer-file-name" => {
            let buffer = buffer_arg(ed, inv, 0)?;
            Ok(ed.buffer_file(buffer).map_or_else(Value::nil, path_value))
        }
        "minibuffer-contents" => {
            let reader = ed.library_guarded();
            Ok(ed
                .minibuffer_input_for(reader.as_deref())
                .map_or_else(Value::nil, Value::Str))
        }
        "minibuffer-set-candidates" => {
            let Some(Value::List(given)) = inv.args.first() else {
                return Err(bad("minibuffer-set-candidates: CANDIDATES is a list"));
            };
            if given.len() > LIVE_CANDIDATES_MAX {
                return Err(bad(format!(
                    "minibuffer-set-candidates: at most {LIVE_CANDIDATES_MAX} candidates"
                )));
            }
            let candidates = given
                .iter()
                .map(|c| match c {
                    Value::Str(text) => Ok(Candidate::new(text.as_str())),
                    Value::List(pair) => match pair.as_slice() {
                        [Value::Str(text), Value::Str(annotation)] => {
                            Ok(Candidate::annotated(text.as_str(), annotation.as_str()))
                        }
                        _ => Err(()),
                    },
                    _ => Err(()),
                })
                .collect::<Result<Vec<_>, ()>>()
                .map_err(|()| {
                    bad("minibuffer-set-candidates: a candidate is TEXT or (TEXT ANNOTATION)")
                })?;
            let reader = ed.library_guarded();
            Ok(Value::Bool(
                ed.minibuffer_set_live(reader.as_deref(), candidates),
            ))
        }
        "buffer-modified-p" => {
            let buffer = buffer_arg(ed, inv, 0)?;
            Ok(Value::Bool(ed.buf(buffer)?.is_modified()))
        }
        "get-file-buffer" => {
            let path = path_arg(inv, 0, "FILE")?;
            Ok(ed.library_file_buffer(&path).map_or_else(Value::nil, |b| {
                int(usize::try_from(b).unwrap_or(usize::MAX))
            }))
        }
        "find-file-noselect" => {
            let path = path_arg(inv, 0, "FILE")?;
            let buffer = match ed.library_file_buffer(&path) {
                Some(b) => b,
                None => ed.visit_file(&path)?,
            };
            Ok(int(usize::try_from(buffer).unwrap_or(usize::MAX)))
        }
        "file-truename" => {
            // `~/` is the owner's home, as the core knows it, not the runtime's.
            let named = str_arg(inv, 0, "FILE")?;
            let home = ed.broker().files().home_dir();
            let path = match (named.strip_prefix("~/"), named == "~", home) {
                (Some(rest), _, Some(home)) => home.join(rest),
                (_, true, Some(home)) => home,
                _ => path_arg(inv, 0, "FILE")?,
            };
            Ok(path_value(&ed.trust().resolve(&path)))
        }
        "executable-find" => {
            // Where a program started from the buffer would be looked for (its project's
            // environment), unless DIRECTORY says where; finding is not running it.
            let program = str_arg(inv, 0, "COMMAND")?;
            let dir = match arg(inv, 1) {
                Some(_) => path_arg(inv, 1, "DIRECTORY")?,
                None => ed.default_directory(inv.buffer),
            };
            Ok(ed
                .broker()
                .processes()
                .executable_find(program, Some(&dir))
                .map_or_else(Value::nil, |p| path_value(&p)))
        }
        "project-current" => {
            let dir = path_arg(inv, 0, "DIRECTORY")?;
            Ok(ed
                .project_of(&dir)
                .as_deref()
                .map_or_else(Value::nil, path_value))
        }
        "trusted-or-ask" => {
            let dir = path_arg(inv, 0, "DIRECTORY")?;
            let reason = crate::unicode::shown_name(str_arg(inv, 1, "REASON")?, 200);
            // A package's reason is said as its own.
            let reason = match ed.library_guarded() {
                Some(p) => format!("{}: {reason}", crate::unicode::shown_name(&p, 80)),
                None => reason,
            };
            // A package the owner lets run code anywhere is never asked about (R65).
            let trusted = ed
                .library_guarded()
                .is_some_and(|p| ed.package_runs_code_anywhere(&p))
                || ed.trusted_or_ask(&dir, &reason);
            // With WHAT, a refusal is the core's error for it, in the same step as the
            // question: nothing runs between them.
            match (trusted, arg(inv, 2)) {
                (false, Some(Value::Str(what))) => {
                    Err(ed.untrusted_error(&dir, &crate::unicode::shown_name(what, 200)))
                }
                _ => Ok(Value::Bool(trusted)),
            }
        }
        "display-buffer" => {
            let buffer = buffer_arg(ed, inv, 0)?;
            let select = truthy(inv.args.get(1));
            if arg(inv, 2).is_some() {
                let beside = buffer_arg(ed, inv, 2)?;
                ed.display_buffer_beside(buffer, beside, select)?;
                return Ok(Value::Bool(true));
            }
            ed.display_buffer(buffer, &crate::window::DisplayAction::new().select(select))?;
            Ok(Value::Bool(true))
        }
        "pdf-sync-forward" => {
            let buffer = buffer_arg(ed, inv, 0)?;
            let file = path_arg(inv, 1, "FILE")?;
            let line = match inv.args.get(2) {
                Some(Value::Int(n)) if *n > 0 => usize::try_from(*n).unwrap_or(usize::MAX),
                _ => return Err(bad("pdf-sync-forward: LINE is a line, from 1")),
            };
            ed.pdf_sync_forward(buffer, &file, line)?;
            Ok(Value::Bool(true))
        }
        _ => unreachable!("only this module's commands"),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use crate::major_mode::{MajorMode, SPECIAL_MODE};
    let docs: &[(&str, Effect, &str)] = &[
        ("compilation-run", Effect::External, "Run a program into a process buffer for the Lisp's compilation-start: NAME PROGRAM ARGS DIR CODE-FROM TIMEOUT CAP PROGRESS SHOW STREAMS HANDLER."),
        ("compilation-kill", Effect::Local, "Stop the run of a name the Lisp started (compilation-start)."),
        ("compilation-show", Effect::Local, "Make the process buffer of a run the Lisp started, with what it printed."),
        ("compilation-output", Effect::Pure, "What a run the Lisp started has printed, without making its buffer."),
        ("next-error-set-locations", Effect::Local, "Set the location list of the Lisp's: OWNER and (FILE LINE SEVERITY MESSAGE) each; next-error goes through it."),
        ("next-error-clear-locations", Effect::Local, "Take away a location list of the Lisp's."),
        ("next-error-locations-p", Effect::Pure, "Whether a location list of the Lisp's is set."),
        ("next-error-next-location", Effect::Local, "Visit the next (with BACKWARD, the previous) location of a list of the Lisp's: its index, or nil past the last."),
        ("next-error-goto-location", Effect::Local, "Visit location N of a list of the Lisp's and make it the one visited last."),
        ("next-error-list-buffer", Effect::Local, "Write a buffer listing a location list of the Lisp's, a line each, in a mode derived from compilation-mode."),
        ("file-local-variables-alist", Effect::Pure, "The file-local variables a buffer's text names (hack-local-variables), each (NAME VALUE)."),
        ("buffer-file-name", Effect::Pure, "The file a buffer visits on this machine, or nil."),
        ("buffer-modified-p", Effect::Pure, "Whether a buffer has changes not saved."),
        ("minibuffer-contents", Effect::Pure, "What is typed in the open prompt, when the code that asks opened it and it is no secret; else nil."),
        ("minibuffer-set-candidates", Effect::Local, "Make a list the candidates of the open prompt, when the code that asks opened it, as they are and in their order. Answers whether the prompt took them."),
        ("get-file-buffer", Effect::Pure, "The buffer that visits a file, or nil."),
        ("find-file-noselect", Effect::Local, "The buffer that visits a file, made if there is none; nothing shown."),
        ("file-truename", Effect::Pure, "A file's name with its links followed, as trust resolves it."),
        ("project-current", Effect::Pure, "The root of the project a directory is in, or nil."),
        ("executable-find", Effect::Pure, "The absolute file name of a program found on exec-path (the PATH a program started in DIRECTORY, or the buffer's directory, would get, then the places programs are installed), or nil. Runs nothing."),
        ("trusted-or-ask", Effect::Local, "Whether code from a directory may run; if not, ask the owner whether to trust it, saying why, and with WHAT fail with the error that says WHAT does not run there."),
        ("display-buffer", Effect::Local, "Show a buffer in another window of the current workspace (the one that shows it, if any); with SELECT, select it; with BESIDE, a buffer, at the right of that buffer's window in its workspace."),
        ("pdf-sync-forward", Effect::Local, "Put a PDF buffer's cursor where a source file's line made it (SyncTeX)."),
    ];
    for &(name, effect, doc) in docs {
        ed.define_command(
            Command::new(name, effect, doc, here!()).returns(move |ed, inv| run(ed, inv, name)),
        );
    }
    ed.define_command(
        Command::new(
            "compile-goto-error",
            Effect::Local,
            "Visit the location of this line of a location list (compilation-mode).",
            here!(),
        )
        .run(|ed, inv| ed.compile_goto_error(inv.buffer)),
    );
    ed.define_major_mode(
        MajorMode::new(
            COMPILATION_MODE,
            "The parent of the modes of location lists: a build's errors, a search's matches, \
             a line each. RET visits the line's location (compile-goto-error).",
            here!(),
        )
        .parent(SPECIAL_MODE)
        .mode_name("Compilation")
        .layer(COMPILATION_MODE_MAP),
    )
    .expect("compilation-mode");
    let normal = format!("{COMPILATION_MODE_MAP}/normal");
    for layer in [COMPILATION_MODE_MAP, normal.as_str()] {
        ed.bind_key_str(layer, "RET", "compile-goto-error")
            .expect("compilation-mode-map's keys");
    }
}
