//! Actions on the selected candidate of a prompt, as embark has them in the owner's
//! configuration: `C-.` (`embark-act`) is a prefix in the minibuffer, and the key after it
//! picks the action; which-key lists the keys. `C-;` (`embark-dwim`) accepts, which is the
//! default action. Each action leaves the prompt first (embark's `embark-quit-after-action`)
//! and then acts from the buffer the prompt was opened from.
//!
//! `C-. E` exports the candidates of a search or a line picker to a buffer of their own,
//! one per line (embark-export to a grep buffer), where `RET` goes to the place of the line
//! point is on, in another window. See docs/design/decisions/pickers.md PICK-0012.

use std::collections::HashMap;
use std::path::PathBuf;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::focus::NODE_PRECEDENCE;
use crate::here;
use crate::minibuffer::{Category, BAD_INPUT, EXIT_MINIBUFFER, MINIBUFFER_LAYER};

use super::worker::{Job, Source};
use super::Target;

/// The context layer of an exported list's buffer, in every input state. Its precedence is
/// that of the layers nodes bring, above evil's states.
pub const EXPORT_LAYER: &str = "export";
/// The export's layer in evil's normal state: `RET` goes to the place of a line, `g r` runs
/// a search again.
pub const EXPORT_NORMAL_LAYER: &str = "export/normal";
/// The export's layer when evil is off: `RET`, and `g` to run a search again.
pub const EXPORT_EMACS_LAYER: &str = "export/emacs";

/// The lines before the first candidate in an exported list.
const EXPORT_HEADER_LINES: usize = 1;

/// The text property that marks the start of each line of an exported list with its
/// number, so that the line is found again however the text around it is edited.
pub const EXPORT_ENTRY_PROP: &str = "export-entry";

/// What the lines of an exported list stand for, and what `RET` does on one.
#[derive(Clone)]
pub(crate) enum ExportKind {
    /// Places in files or in a buffer (search matches, lines, references): `RET` goes to
    /// the place in another window. The wgrep package makes them editable.
    Places,
    /// Files: `RET` visits the file.
    Files,
    /// Buffers: `RET` switches to the buffer.
    Buffers,
    /// Anything else: `RET` runs the prompt's action on the line's candidate, for the
    /// principal that opened the prompt (`None`: the owner), in the chain it was opened
    /// in, as answering it would (spec/input/minibuffer.md#R101, principals R88).
    Candidates(
        crate::minibuffer::PromptAction,
        Option<crate::principal::Principal>,
        Vec<String>,
    ),
}

/// An exported list: where each of its lines leads.
pub(crate) struct Export {
    /// What the paths of matches are relative to.
    root: PathBuf,
    /// The buffer a line target is a line of.
    origin: BufferId,
    kind: ExportKind,
    targets: Vec<Target>,
    /// Each line's candidate as the prompt had it, and the length of its place prefix.
    texts: Vec<String>,
    prefixes: Vec<usize>,
    /// For a search, its input, to run it again ([`Editor::export_refresh`]).
    search: Option<String>,
    header: String,
    /// The search running again, the number of its input, and its progress (decision
    /// 0102: `C-g` or `progress-cancel` stops it).
    refresh: Option<(Job, u64, crate::progress::ProgressReporter)>,
}

/// What an action acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    File(PathBuf),
    Buffer(String),
    Match {
        path: PathBuf,
        line: usize,
        column: Option<usize>,
    },
    Line(usize),
    Text(String),
}

fn nothing_selected() -> WireError {
    WireError::new(BAD_INPUT, "No candidate is selected")
}

fn not_for(what: &str) -> WireError {
    WireError::new(BAD_INPUT, format!("This action is not for {what}"))
}

impl Act {
    fn kind(&self) -> &'static str {
        match self {
            Act::File(_) => "a file",
            Act::Buffer(_) => "a buffer",
            Act::Match { .. } => "a search match",
            Act::Line(_) => "a line",
            Act::Text(_) => "this candidate",
        }
    }
}

/// The command `name` with `args`, as a command of its own; its failure is the caller's.
fn run(ed: &mut Editor, name: &str, args: Vec<Value>) -> Result<(), WireError> {
    match ed.run_command_with_args(name, None, args) {
        crate::KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

impl Editor {
    /// What the selected candidate of the open prompt stands for.
    fn embark_target(&self) -> Result<Act, WireError> {
        let minibuffer = self
            .minibuffer()
            .ok_or_else(|| WireError::new(BAD_INPUT, "No prompt is active"))?;
        let at = minibuffer.selected().ok_or_else(nothing_selected)?;
        let candidate = minibuffer.matched(at).ok_or_else(nothing_selected)?;
        Ok(match minibuffer.category() {
            Some(Category::Picker) => {
                let session = self
                    .pickers
                    .session
                    .as_ref()
                    .filter(|s| s.serial == minibuffer.serial())
                    .ok_or_else(nothing_selected)?;
                match session.targets.get(at).ok_or_else(nothing_selected)? {
                    Target::File(path) => {
                        Act::File(super::printed_file_or_error(&session.root, path)?)
                    }
                    Target::Match { path, line, column } => Act::Match {
                        path: super::printed_file_or_error(&session.root, path)?,
                        line: *line,
                        column: *column,
                    },
                    Target::Line(line) => Act::Line(*line),
                }
            }
            Some(Category::Files { dir }) => {
                Act::File(self.expand_path(&minibuffer.full(candidate), dir))
            }
            Some(Category::Buffers) => Act::Buffer(candidate.text.clone()),
            Some(Category::Projects) => {
                let dir = self.default_directory(self.current_buffer());
                Act::File(self.expand_path(&candidate.text, &dir))
            }
            Some(_) | None => Act::Text(candidate.text.clone()),
        })
    }

    /// Leave the prompt for an action, as embark does before it acts.
    fn embark_leave(&mut self) {
        self.abort_prompt();
    }

    fn embark_other_window(&mut self) -> Result<(), WireError> {
        let act = self.embark_target()?;
        let args = match &act {
            Act::File(path) | Act::Match { path, .. } => {
                vec![Value::Str(path.display().to_string())]
            }
            Act::Buffer(name) => vec![Value::Str(name.clone())],
            other => return Err(not_for(other.kind())),
        };
        self.embark_leave();
        match act {
            Act::Buffer(_) => run(self, "switch-to-buffer-other-window", args),
            Act::File(_) => run(self, "find-file-other-window", args),
            Act::Match { line, column, .. } => {
                run(self, "find-file-other-window", args)?;
                self.go_to_place(self.current_buffer(), line.saturating_sub(1), column)
            }
            _ => Ok(()),
        }
    }

    fn embark_copy(&mut self) -> Result<(), WireError> {
        let text = match self.embark_target()? {
            Act::File(path) => path.display().to_string(),
            Act::Buffer(name) | Act::Text(name) => name,
            Act::Match { .. } | Act::Line(_) => {
                let minibuffer = self.minibuffer().ok_or_else(nothing_selected)?;
                minibuffer
                    .selected_candidate()
                    .ok_or_else(nothing_selected)?
                    .text
                    .clone()
            }
        };
        self.embark_leave();
        self.set_message(format!("Copied: {text}"));
        self.kill_ring.push(text);
        Ok(())
    }

    /// The selected file, which must be a file and not a directory.
    fn embark_file(&self) -> Result<PathBuf, WireError> {
        let act = self.embark_target()?;
        let Act::File(path) = act else {
            return Err(not_for(act.kind()));
        };
        let is_file = self
            .broker
            .files()
            .metadata(&path)
            .is_ok_and(|m| m.kind == crate::fs::FileKind::File);
        if !is_file {
            return Err(not_for("a directory or a missing file"));
        }
        Ok(path)
    }

    /// Delete the selected file after a yes, as embark's `d` (`delete-file`, which embark
    /// confirms). Buffers visiting it stay, with their text.
    fn embark_delete_file(&mut self) -> Result<(), WireError> {
        let path = self.embark_file()?;
        self.embark_leave();
        let shown = self.abbreviate_path(&path);
        self.confirm(&format!("Delete {shown}?"), move |ed| {
            ed.broker
                .files()
                .remove_file(&path)
                .map_err(|e| WireError::new(crate::files::FILE_ERROR, e.to_string()))?;
            ed.set_message(format!("Deleted {}", ed.abbreviate_path(&path)));
            Ok(crate::minibuffer::AfterPrompt::Done)
        })
    }

    /// Read a new name for the selected file and rename it, as embark's `r`
    /// (`rename-file`). A name that exists is refused. Buffers visiting the file follow it.
    fn embark_rename_file(&mut self) -> Result<(), WireError> {
        let path = self.embark_file()?;
        self.embark_leave();
        let shown = self.abbreviate_path(&path);
        let dir = path.parent().map(PathBuf::from).unwrap_or_default();
        // A file prompt, as rename-file's read-file-name: paths complete and are annotated.
        let completion = crate::files::PathCompletion { dir: dir.clone() };
        let prompt =
            crate::minibuffer::Prompt::call(format!("Rename {shown} to: "), move |ed, answer| {
                let to = ed.expand_path(answer.trim(), &dir);
                if answer.trim().is_empty() || to == path {
                    ed.set_message("Not renamed");
                    return Ok(crate::minibuffer::AfterPrompt::Done);
                }
                if ed.broker.files().metadata(&to).is_ok() {
                    return Err(WireError::new(
                        crate::files::FILE_ERROR,
                        format!("{} already exists", ed.abbreviate_path(&to)),
                    ));
                }
                ed.broker
                    .files()
                    .rename(&path, &to)
                    .map_err(|e| WireError::new(crate::files::FILE_ERROR, e.to_string()))?;
                ed.files_moved(&path, &to);
                ed.set_message(format!("Renamed to {}", ed.abbreviate_path(&to)));
                Ok(crate::minibuffer::AfterPrompt::Done)
            });
        self.prompt(
            prompt
                .keep_order()
                .completion(completion)
                .initial_input(shown),
        )
    }

    fn embark_kill_buffer(&mut self) -> Result<(), WireError> {
        let act = self.embark_target()?;
        let Act::Buffer(name) = act else {
            return Err(not_for(act.kind()));
        };
        self.embark_leave();
        run(self, "kill-buffer", vec![Value::Str(name)])
    }

    /// Put the candidates the open prompt shows into a new buffer, one to a line, in the
    /// prompt's order, and show it (embark-export). A search exports all its matches, not
    /// only the best shown. See [`ExportKind`] for what each kind of list becomes.
    fn embark_export(&mut self) -> Result<(), WireError> {
        let minibuffer = self.minibuffer().ok_or_else(nothing_selected)?;
        let serial = minibuffer.serial();
        let prompt = minibuffer
            .prompt()
            .trim_end()
            .trim_end_matches(':')
            .to_owned();
        let input = self.buf(minibuffer.buffer())?.text();
        let picker = minibuffer.category() == Some(&Category::Picker);
        let mut search = None;
        let (kind, root, items): (ExportKind, PathBuf, Vec<(String, Target)>) = if picker {
            let session = self
                .pickers
                .session
                .as_ref()
                .filter(|s| s.serial == serial)
                .ok_or_else(|| not_for("this prompt"))?;
            let root = session.root.clone();
            let items: Vec<(String, Target)> = if session.job.is_search() {
                search = Some(input.clone());
                session.job.all()
            } else {
                (0..minibuffer.matches().len())
                    .filter_map(|i| {
                        let shown = minibuffer.matched(i)?.text.clone();
                        Some((shown, session.targets.get(i)?.clone()))
                    })
                    .collect()
            };
            let files = items
                .first()
                .is_some_and(|(_, target)| matches!(target, Target::File(_)));
            let kind = if files {
                ExportKind::Files
            } else {
                ExportKind::Places
            };
            (kind, root, items)
        } else {
            let shown: Vec<String> = (0..minibuffer.matches().len())
                .filter_map(|i| minibuffer.matched(i).map(|c| minibuffer.full(c)))
                .collect();
            match minibuffer.category() {
                Some(Category::Files { dir }) => {
                    let items = shown
                        .into_iter()
                        .map(|full| {
                            let path = self.expand_path(&full, dir);
                            (full, Target::File(path.display().to_string()))
                        })
                        .collect();
                    (ExportKind::Files, PathBuf::new(), items)
                }
                Some(Category::Buffers) => (ExportKind::Buffers, PathBuf::new(), texts(shown)),
                _ => {
                    let action = minibuffer.action().clone();
                    let opener = self.minibuffer.opened_by.clone();
                    let chain = self.minibuffer.opened_chain.clone();
                    (
                        ExportKind::Candidates(action, opener, chain),
                        PathBuf::new(),
                        texts(shown),
                    )
                }
            }
        };
        if items.is_empty() {
            return Err(WireError::new(BAD_INPUT, "Nothing to export"));
        }
        self.embark_leave();
        let origin = self.current_buffer();
        let base = format!("*Embark Export: {}*", input.trim());
        let mut name = base.clone();
        let mut n = 2;
        while self.find_buffer_here(&name).is_some() {
            name = format!("{base}<{n}>");
            n += 1;
        }
        let mut export = Export {
            root,
            origin,
            kind,
            targets: Vec::new(),
            texts: Vec::new(),
            prefixes: Vec::new(),
            search,
            header: format!("{prompt} {input}"),
            refresh: None,
        };
        let text = self.export_fill(&mut export, items);
        let workspace = self.current_workspace();
        let buffer = self.create_text_node(workspace, &name, &text)?;
        self.export_mark_entries(buffer, &export);
        self.set_buffer_read_only(buffer, true)?;
        let count = export.texts.len();
        let places = matches!(export.kind, ExportKind::Places);
        let exports = &mut self.pickers.exports;
        let tree = &self.tree;
        exports.retain(|id, _| tree.buffer(*id).is_some());
        exports.insert(buffer, export);
        self.switch_to_buffer(buffer)?;
        self.set_message(format!("{count} exported; RET goes to one"));
        if places {
            self.packages_exported(buffer);
        }
        Ok(())
    }

    /// Lay out `items` as the export's lines: its header, then one line per item. A place
    /// is `file:line:` (or `line:` for a line of a buffer) and the line's text as it is now,
    /// read from the buffer visiting the file or from the file, so that an edit of the
    /// export can be written back (the wgrep package). Fills `export`'s targets, texts and
    /// prefixes; returns the buffer's text.
    fn export_fill(&self, export: &mut Export, items: Vec<(String, Target)>) -> String {
        let mut files: HashMap<PathBuf, Option<Vec<String>>> = HashMap::new();
        let mut text = format!("{}\n", export.header);
        for (shown, target) in items {
            let (prefix, body) = match &target {
                Target::Match { path, line, .. } => {
                    let prefix = format!("{path}:{line}:");
                    let file = super::printed_file(&export.root, path);
                    let lines = match &file {
                        Some(file) => files
                            .entry(file.clone())
                            .or_insert_with(|| self.export_read_lines(file))
                            .as_ref(),
                        None => None,
                    };
                    let body = lines
                        .and_then(|lines| lines.get(line.saturating_sub(1)).cloned())
                        .unwrap_or_else(|| after_prefix(&shown, path, *line));
                    (prefix, body)
                }
                Target::Line(line) => {
                    let body = self
                        .buffer(export.origin)
                        .filter(|leaf| *line < leaf.len_lines())
                        .map(|leaf| {
                            let start = leaf.line_start(*line);
                            let end = leaf.line_end(*line);
                            leaf.substring(start, end).unwrap_or_default()
                        })
                        .unwrap_or_default();
                    (
                        format!("{}:", line + 1),
                        body.trim_end_matches('\n').to_owned(),
                    )
                }
                Target::File(_) => (String::new(), shown.clone()),
            };
            let line = format!("{prefix}{body}");
            text.push_str(&line);
            text.push('\n');
            export.prefixes.push(prefix.chars().count());
            export.texts.push(match &target {
                Target::File(_) => shown,
                _ => line,
            });
            export.targets.push(target);
        }
        text
    }

    /// The lines of `file`: the buffer visiting it, else the file. `None` if neither reads.
    fn export_read_lines(&self, file: &std::path::Path) -> Option<Vec<String>> {
        if let Some(leaf) = self.find_file_buffer(file).and_then(|id| self.buffer(id)) {
            return Some(leaf.text().lines().map(str::to_owned).collect());
        }
        let bytes = self
            .broker
            .files()
            .read(file, crate::DEFAULT_MAX_FILE_SIZE)
            .ok()?;
        let text = String::from_utf8(bytes).ok()?;
        Some(text.lines().map(str::to_owned).collect())
    }

    /// Mark each line of the export with [`EXPORT_ENTRY_PROP`], its number, so that the
    /// line can be found again however the text around it is edited.
    fn export_mark_entries(&mut self, buffer: BufferId, export: &Export) {
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return;
        };
        for (entry, prefix) in export.prefixes.iter().enumerate() {
            let line = EXPORT_HEADER_LINES + entry;
            if line >= leaf.len_lines() {
                break;
            }
            let start = leaf.line_start(line);
            let end = (start + (*prefix).max(1)).min(leaf.line_end(line).max(start + 1));
            leaf.set_prop_raw(start, end, EXPORT_ENTRY_PROP, &Value::Int(entry as i64));
        }
    }

    /// The entry of the export `buffer` that the text at `pos` belongs to: the nearest
    /// marked prefix at or before it.
    fn export_entry_at(&self, buffer: BufferId, pos: usize) -> Option<usize> {
        let leaf = self.buffer(buffer)?;
        let spans = leaf.prop_spans(EXPORT_ENTRY_PROP);
        let i = spans.partition_point(|span| span.start <= pos);
        let span = spans.get(i.checked_sub(1)?)?;
        match span.value {
            Value::Int(n) => usize::try_from(n).ok(),
            _ => None,
        }
    }

    /// Go to what the line at point of the exported list `buffer` stands for: a place in
    /// another window, a file, a buffer, or the prompt's action on the candidate.
    fn export_goto(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let point = self.buf(buffer)?.point();
        let entry = self
            .export_entry_at(buffer, point)
            .ok_or_else(|| WireError::new(BAD_INPUT, "No place on this line"))?;
        let export = self
            .pickers
            .exports
            .get(&buffer)
            .ok_or_else(|| WireError::new(BAD_INPUT, "This buffer is not an exported list"))?;
        let (root, origin) = (export.root.clone(), export.origin);
        let text = export.texts.get(entry).cloned().unwrap_or_default();
        match (&export.kind, export.targets.get(entry).cloned()) {
            (ExportKind::Buffers, _) => run(self, "switch-to-buffer", vec![Value::Str(text)]),
            (ExportKind::Candidates(action, opener, chain), _) => {
                // As if the prompt had been answered with it: the action runs when this
                // command is done, for whoever opened the prompt, never the owner in its
                // place (R101), in the chain it was opened in (principals R88).
                let opener = opener.clone();
                self.minibuffer.accepted_chain = chain.clone();
                self.minibuffer.accepted = Some((action.clone(), text));
                self.minibuffer.accepted_opener = opener;
                Ok(())
            }
            (_, Some(Target::Match { path, line, column })) => {
                let path = super::printed_file_or_error(&root, &path)?
                    .display()
                    .to_string();
                run(self, "find-file-other-window", vec![Value::Str(path)])?;
                self.go_to_place(self.current_buffer(), line.saturating_sub(1), column)
            }
            (_, Some(Target::Line(line))) => {
                let name = self
                    .buffer_name(origin)
                    .ok_or_else(|| WireError::new(BAD_INPUT, "Its buffer is gone"))?
                    .to_owned();
                run(
                    self,
                    "switch-to-buffer-other-window",
                    vec![Value::Str(name)],
                )?;
                self.go_to_place(origin, line, None)
            }
            (_, Some(Target::File(path))) => {
                let path = super::printed_file_or_error(&root, &path)?
                    .display()
                    .to_string();
                run(self, "find-file", vec![Value::Str(path)])
            }
            (_, None) => Err(WireError::new(BAD_INPUT, "No place on this line")),
        }
    }

    /// `g r`: run the search an export came from again, with the same input in the same
    /// directory, and list what it finds now in place of the old list. Refused while a
    /// package says the export has edits not yet applied (wgrep's).
    fn export_refresh(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let export = self
            .pickers
            .exports
            .get(&buffer)
            .ok_or_else(|| WireError::new(BAD_INPUT, "This buffer is not an exported list"))?;
        let Some(query) = export.search.clone() else {
            return Err(WireError::new(
                BAD_INPUT,
                "Only an exported search is run again",
            ));
        };
        if let Some(why) = self.packages_export_busy(buffer) {
            return Err(WireError::new(BAD_INPUT, why));
        }
        let root = export.root.clone();
        let job = Job::start(
            Source::Search {
                root,
                debounce: std::time::Duration::ZERO,
            },
            self.broker.processes().clone(),
            self.broker.files().clone(),
            self.broker.waker(),
            crate::PickOrder::default(),
        );
        let generation = job.set_query(&query);
        let reporter =
            self.make_progress_reporter(&format!("Searching again for {}", query.trim()), None);
        if let Some(export) = self.pickers.exports.get_mut(&buffer) {
            export.refresh = Some((job, generation, reporter));
        }
        self.set_message(format!("Searching again for {}", query.trim()));
        Ok(())
    }

    /// Take the results of the searches run again ([`Editor::export_refresh`]) that have
    /// finished, and list them. Returns whether one did.
    pub(crate) fn exports_poll(&mut self) -> bool {
        // A search cancelled is stopped (dropping its job kills rg); the list stays.
        let mut stopped = false;
        for export in self.pickers.exports.values_mut() {
            if export
                .refresh
                .as_ref()
                .is_some_and(|(_, _, reporter)| reporter.is_cancelled())
            {
                if let Some((_, _, reporter)) = export.refresh.take() {
                    reporter.done();
                }
                stopped = true;
            }
        }
        if stopped {
            self.set_message("Search stopped; the list is as it was");
        }
        let done: Vec<BufferId> = self
            .pickers
            .exports
            .iter_mut()
            .filter_map(|(buffer, export)| {
                let (job, generation, _) = export.refresh.as_ref()?;
                let update = job.take()?;
                (update.generation == *generation && !update.running).then_some(*buffer)
            })
            .collect();
        for buffer in &done {
            self.export_relist(*buffer);
        }
        stopped || !done.is_empty()
    }

    fn export_relist(&mut self, buffer: BufferId) {
        let Some(mut export) = self.pickers.exports.remove(&buffer) else {
            return;
        };
        let Some((job, _, reporter)) = export.refresh.take() else {
            self.pickers.exports.insert(buffer, export);
            return;
        };
        reporter.done();
        // Edits made while it ran (the export stays writable): the list stays as it is
        // and the package's reason is said, as at the start (wgrep's R31).
        // spec: packages/wgrep#R31
        self.pickers.exports.insert(buffer, export);
        if let Some(why) = self.packages_export_busy(buffer) {
            drop(job);
            self.set_message(why);
            return;
        }
        let Some(mut export) = self.pickers.exports.remove(&buffer) else {
            return;
        };
        let items = job.all();
        drop(job);
        export.targets.clear();
        export.texts.clear();
        export.prefixes.clear();
        let text = self.export_fill(&mut export, items);
        let count = export.texts.len();
        let replaced =
            self.buffer(buffer).is_some() && self.export_replace_text(buffer, &text).is_ok();
        if replaced {
            self.export_mark_entries(buffer, &export);
        }
        self.pickers.exports.insert(buffer, export);
        if replaced {
            self.set_message(format!("{count} found again"));
            self.packages_exported(buffer);
        }
    }

    /// Replace the whole text of the export `buffer`, read-only text and all, as one undo
    /// step; the buffer stays as writable as it was.
    fn export_replace_text(&mut self, buffer: BufferId, text: &str) -> Result<(), WireError> {
        let was = self.buf(buffer)?.is_read_only();
        self.set_buffer_read_only(buffer, false)?;
        let result = self.edit(buffer, edom_protocol::TxnSource::Native, None, |rec| {
            let len = rec.buffer().len_chars();
            rec.set_prop(0, len, crate::READ_ONLY_PROP, &Value::nil())?;
            rec.set_prop(0, len, EXPORT_ENTRY_PROP, &Value::nil())?;
            rec.delete(0, len)?;
            rec.insert(0, text)?;
            rec.set_point(0)
        });
        self.set_buffer_read_only(buffer, was)?;
        result.map(|_| ())
    }

    /// The lines of the export `buffer` that are places, for a package that edits them
    /// (wgrep): `None` unless `buffer` is an export of places.
    pub fn exported_places(&self, buffer: BufferId) -> Option<Vec<ExportedPlace>> {
        let export = self.pickers.exports.get(&buffer)?;
        if !matches!(export.kind, ExportKind::Places) {
            return None;
        }
        Some(
            export
                .targets
                .iter()
                .enumerate()
                .map(|(entry, target)| {
                    let (file, line) = match target {
                        Target::Match { path, line, .. } => (
                            super::printed_file(&export.root, path),
                            line.saturating_sub(1),
                        ),
                        Target::Line(line) => (None, *line),
                        Target::File(path) => (super::printed_file(&export.root, path), 0),
                    };
                    ExportedPlace {
                        entry,
                        prefix: export.prefixes.get(entry).copied().unwrap_or(0),
                        file,
                        buffer: export.origin,
                        line,
                    }
                })
                .collect(),
        )
    }

    /// Say that the place of entry `entry` of the export `buffer` is now line `line`
    /// (counted from 0) of its file or buffer, after an edit moved it.
    pub fn set_exported_place_line(&mut self, buffer: BufferId, entry: usize, line: usize) {
        let Some(export) = self.pickers.exports.get_mut(&buffer) else {
            return;
        };
        match export.targets.get_mut(entry) {
            Some(Target::Match { line: at, .. }) => *at = line + 1,
            Some(Target::Line(at)) => *at = line,
            _ => {}
        }
    }

    /// Whether `buffer` is an exported list.
    pub fn is_export(&self, buffer: BufferId) -> bool {
        self.pickers.exports.contains_key(&buffer)
    }

    /// The entry of the export `buffer` that position `pos` is in, if it is an export.
    pub fn exported_entry_at(&self, buffer: BufferId, pos: usize) -> Option<usize> {
        self.pickers.exports.get(&buffer)?;
        self.export_entry_at(buffer, pos)
    }
}

/// Candidates that are their own text.
fn texts(shown: Vec<String>) -> Vec<(String, Target)> {
    shown
        .into_iter()
        .map(|text| (text, Target::File(String::new())))
        .collect()
}

/// What a search showed after its `path:line: ` prefix.
fn after_prefix(shown: &str, path: &str, line: usize) -> String {
    shown
        .strip_prefix(&format!("{path}:{line}: "))
        .unwrap_or(shown)
        .to_owned()
}

/// A line of an export of places, as [`Editor::exported_places`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedPlace {
    /// Its number among the export's lines, as [`EXPORT_ENTRY_PROP`] marks it.
    pub entry: usize,
    /// How many characters at the start of its line are the `file:line:` prefix.
    pub prefix: usize,
    /// The file it is a line of; `None` for a line of the buffer `buffer`.
    pub file: Option<PathBuf>,
    /// The buffer the export was made from: the one a line without a file is a line of.
    pub buffer: BufferId,
    /// Its line there, counted from 0.
    pub line: usize,
}

/// Define the actions, their keys after `C-.` in the minibuffer, and the exported list's
/// layer.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    for layer in [EXPORT_LAYER, EXPORT_NORMAL_LAYER, EXPORT_EMACS_LAYER] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    ed.set_prefix_label_str(MINIBUFFER_LAYER, "C-.", "Act")
        .expect("valid key");
    ed.bind_key_str(MINIBUFFER_LAYER, "C-;", EXIT_MINIBUFFER)
        .expect("valid binding");

    ed.define_command(
        Command::new(
            "embark-other-window",
            External,
            "Leave the prompt and open the selected file, search match or buffer in another \
             window, as find-file-other-window and switch-to-buffer-other-window do.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "C-. o")])
        .run(|ed, _| ed.embark_other_window()),
    );
    ed.define_command(
        Command::new(
            "embark-copy",
            Local,
            "Leave the prompt and put the selected candidate on the kill ring: a file's absolute \
             path, a buffer's name, a match's or a line's text.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "C-. w")])
        .run(|ed, _| ed.embark_copy()),
    );
    ed.define_command(
        Command::new(
            "embark-delete-file",
            External,
            "Leave the prompt and delete the selected file after a yes. Buffers visiting it stay.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "C-. d")])
        .run(|ed, _| ed.embark_delete_file()),
    );
    ed.define_command(
        Command::new(
            "embark-rename-file",
            External,
            "Leave the prompt, read a new name for the selected file and rename it. A name that \
             exists is refused; buffers visiting the file follow it.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "C-. r")])
        .run(|ed, _| ed.embark_rename_file()),
    );
    ed.define_command(
        Command::new(
            "embark-kill-buffer",
            Local,
            "Leave the prompt and remove the selected buffer, asking first if it has unsaved \
             changes, as kill-buffer does.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "C-. k")])
        .run(|ed, _| ed.embark_kill_buffer()),
    );
    ed.define_command(
        Command::new(
            "embark-export",
            Local,
            "Leave the prompt and put the candidates it shows into a new buffer, one to a line, \
             in its order: a search's are all its matches, not only those shown. RET on a line \
             goes to a place in another window, visits a file, switches to a buffer, or runs the \
             prompt's action on that candidate. With the wgrep package an export of places can \
             be edited and the edits written back to the files.",
            here!(),
        )
        .keys(&[(MINIBUFFER_LAYER, "C-. E"), (MINIBUFFER_LAYER, "C-c C-e")])
        .run(|ed, _| ed.embark_export()),
    );
    ed.define_command(
        Command::new(
            "export-goto",
            External,
            "In a list exported from a prompt, go to what the line at point stands for: a place \
             in another window, a file, a buffer, or the prompt's action on the candidate.",
            here!(),
        )
        .keys(&[(EXPORT_NORMAL_LAYER, "RET"), (EXPORT_EMACS_LAYER, "RET")])
        .run(|ed, inv| ed.export_goto(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "export-refresh",
            External,
            "In a search exported from a prompt, run the search again with the same input in the \
             same directory and list what it finds now. Refused while the list has edits not yet \
             written back. Runs rg.",
            here!(),
        )
        .keys(&[(EXPORT_NORMAL_LAYER, "g r"), (EXPORT_EMACS_LAYER, "g")])
        .run(|ed, inv| ed.export_refresh(inv.buffer)),
    );
}
