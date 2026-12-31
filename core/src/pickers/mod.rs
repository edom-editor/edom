//! Pickers: a project's files, a search across them, the lines of a buffer, recent files and
//! known projects, each read in the minibuffer.
//!
//! - A *project* is a directory: for a file, the nearest directory above it that holds a
//!   `.jj` or a `.git`, or failing that the nearest that holds one of [`PROJECT_MARKERS`].
//!   The editor remembers the projects files were opened from and the files that were
//!   opened; both lists are part of the session ([`crate::SavedSession`]).
//! - The file finder and the searches are prompts whose candidates are found and matched on
//!   worker threads (`worker`): `rg` is run through [`crate::process`], its output is read
//!   as it comes, and the minibuffer is handed the best matches, their number, and whether
//!   more are coming ([`crate::Minibuffer::progress`]). The editor's thread starts the work,
//!   passes on each change of the input, and takes results in
//!   [`Editor::poll_background`]. It never matches, lists or waits.
//! - While a search prompt or a line prompt is open, the window the prompt was opened from
//!   shows the selected candidate's place (a *preview*). Closing the prompt puts back what
//!   the window showed; accepting then goes to the place for good.
//!
//! See docs/design/decisions/pickers.md.

mod embark;
pub mod outline;
mod worker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::EVIL_LEADER_LAYER;
use crate::files::FILE_ERROR;
use crate::fs::{FileAccess, FileKind};
use crate::here;
use crate::minibuffer::{
    AfterPrompt, Candidate, Category, Progress, Prompt, PromptAction, BAD_INPUT,
};
use crate::process::ProcessRunner;
use crate::tree::NodeId;
use crate::window::WindowId;

pub use embark::{ExportedPlace, EXPORT_ENTRY_PROP, EXPORT_LAYER, EXPORT_NORMAL_LAYER};
use outline::Language;
pub use worker::Place as FilePlace;
pub(crate) use worker::Source;
use worker::{Job, Target};
pub use worker::{
    NO_DEFINITIONS, PICKER_LIMIT, RIPGREP, SEARCH_DEBOUNCE, SEARCH_LIMIT, SEARCH_MIN_INPUT,
};

/// What makes a directory a project when it is not under version control, in no order: the
/// nearest directory holding any of them is the project.
/// The file a row of a picker names: `path`, printed by a program that ran in `root` (a
/// local path, or a remote name's text), as a name of the machine it ran on
/// (spec/platform/remote-files.md#R181, R175). Never a name of another host, nor `root`'s
/// text joined with printed text: `None` for a name that is neither.
pub(crate) fn printed_file(root: &Path, path: &str) -> Option<PathBuf> {
    crate::remote::printed_path(root, path)
}

/// [`printed_file`], or the error that says it names no file.
fn printed_file_or_error(root: &Path, path: &str) -> Result<PathBuf, WireError> {
    printed_file(root, path).ok_or_else(|| {
        WireError::new(
            FILE_ERROR,
            format!(
                "Not a file of {}: {}",
                crate::unicode::shown_name(&root.display().to_string(), 200),
                crate::unicode::shown_name(path, 200)
            ),
        )
    })
}

pub const PROJECT_MARKERS: [&str; 5] = [
    "flake.nix",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
];
/// The directories of the version control systems, in the order they are looked for.
pub const PROJECT_VCS: [&str; 2] = [".jj", ".git"];
/// How many recently opened files are remembered.
pub const RECENT_FILES_MAX: usize = 200;
/// How many projects are remembered.
pub const PROJECTS_MAX: usize = 100;
/// A file larger than this is not read to preview a match in it.
pub const PREVIEW_MAX_FILE_SIZE: u64 = 1024 * 1024;

/// A directory with more entries is not listed to preview it: each is read, on the editor's
/// thread, as the selection moves over it.
pub const PREVIEW_MAX_DIR_ENTRIES: usize = 500;

/// What the window of a prompt showed when the prompt opened.
pub(crate) struct Snapshot {
    buffer: BufferId,
    point: usize,
    start: usize,
}

/// The place a candidate stands for, as a preview shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// A picker's candidate.
    Target(Target),
    /// A file, by its absolute path.
    File(PathBuf),
}

/// What the window of a prompt showed before the prompt's preview, and what the preview
/// has touched.
struct Preview {
    /// The prompt's [`crate::Minibuffer::serial`].
    serial: u64,
    buffer: BufferId,
    point: usize,
    start: usize,
    /// The place shown now.
    shown: Option<Place>,
    /// The prompt was accepted.
    accepted: bool,
    /// Buffers made to show a file no buffer visited.
    created: Vec<BufferId>,
    /// Other buffers shown, with their point and its owning window from before.
    borrowed: Vec<(BufferId, usize, Option<WindowId>)>,
}

/// An open picker prompt and its background work.
struct Session {
    /// The prompt's [`crate::Minibuffer::serial`].
    serial: u64,
    /// What the candidates' paths are relative to.
    root: PathBuf,
    job: Job,
    /// The number of the input the job was last given.
    generation: u64,
    /// The input the candidates shown belong to.
    applied: Option<u64>,
    /// What each candidate of the prompt stands for.
    targets: Vec<Target>,
    /// For the headings of a live web page: the element of the heading on each line.
    nodes: HashMap<usize, NodeId>,
    /// Buffers a preview made, to be removed when the prompt is done.
    created: Vec<BufferId>,
    /// Set when the prompt is accepted: what was chosen.
    chosen: Option<Target>,
    accepted: bool,
    /// A chosen file opens in another window.
    other_window: bool,
}

/// A picker prompt that was accepted, until its action has run.
struct Accepted {
    root: PathBuf,
    chosen: Option<Target>,
    created: Vec<BufferId>,
    nodes: HashMap<usize, NodeId>,
    other_window: bool,
}

/// The editor's picker state.
pub(crate) struct Pickers {
    session: Option<Session>,
    accepted: Option<Accepted>,
    /// The preview of the open prompt, if it has one.
    preview: Option<Preview>,
    /// Buffers a preview of a prompt without a picker made: to go when the prompt closes
    /// unanswered, or after its action has run.
    discard: Vec<BufferId>,
    leftover: Vec<BufferId>,
    /// The buffers made by exporting a picker's candidates (embark), and where each line
    /// leads.
    exports: HashMap<BufferId, embark::Export>,
    /// Most recent first.
    recent_files: Vec<PathBuf>,
    /// Most recent first.
    projects: Vec<PathBuf>,
    /// The project of a workspace that was made for one, for its buffers without a file.
    workspace_projects: HashMap<NodeId, PathBuf>,
    /// The project of each directory asked about, for mode lines: finding a
    /// project costs `stat` calls, and a mode line is drawn every frame.
    project_names: Mutex<HashMap<PathBuf, Option<PathBuf>>>,
    debounce: Duration,
}

impl Default for Pickers {
    fn default() -> Pickers {
        Pickers {
            session: None,
            accepted: None,
            preview: None,
            discard: Vec::new(),
            leftover: Vec::new(),
            exports: HashMap::new(),
            recent_files: Vec::new(),
            projects: Vec::new(),
            workspace_projects: HashMap::new(),
            project_names: Mutex::new(HashMap::new()),
            debounce: SEARCH_DEBOUNCE,
        }
    }
}

/// The project directory of `dir`: see the module's description.
fn project_root(files: &FileAccess, dir: &Path) -> Option<PathBuf> {
    let has = |dir: &Path, name: &str| files.metadata(&dir.join(name)).is_ok();
    let mut marked = None;
    for ancestor in dir.ancestors() {
        if PROJECT_VCS.iter().any(|name| has(ancestor, name)) {
            return Some(ancestor.to_owned());
        }
        if marked.is_none() && PROJECT_MARKERS.iter().any(|name| has(ancestor, name)) {
            marked = Some(ancestor.to_owned());
        }
    }
    marked
}

/// Put `item` at the front of `list`, once, and keep `list` within `max`. Returns whether
/// the list changed.
fn remember(list: &mut Vec<PathBuf>, item: &Path, max: usize) -> bool {
    if list.first().is_some_and(|first| first == item) {
        return false;
    }
    list.retain(|other| other != item);
    list.insert(0, item.to_owned());
    list.truncate(max);
    true
}

fn project_name(root: &Path) -> String {
    root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

impl Editor {
    // ----- settings ------------------------------------------------------------------------

    /// Run programs through `runner` from now on. Every program the core starts goes
    /// through it ([`crate::process`]).
    pub fn set_process_runner(&mut self, runner: Arc<dyn ProcessRunner>) {
        self.broker.set_process_runner(runner);
    }

    /// Put every program the core starts to `policy` from now on, before it is run: the
    /// capability check of [`crate::process`]. `None` allows everything (the default).
    pub fn set_process_policy(&mut self, policy: Option<crate::process::ProcessPolicy>) {
        self.broker.set_process_policy(policy);
    }

    /// How long the input of a search prompt must be left alone before the search runs.
    /// [`SEARCH_DEBOUNCE`] unless set.
    pub fn set_search_debounce(&mut self, time: Duration) {
        self.pickers.debounce = time;
    }

    // ----- projects and recent files -------------------------------------------------------

    /// The project `path`, a directory, belongs to: the nearest directory from `path`
    /// upwards that holds `.jj` or `.git`, or failing that the nearest that holds one of
    /// [`PROJECT_MARKERS`]. `None` when there is neither.
    pub fn project_of(&self, path: impl AsRef<Path>) -> Option<PathBuf> {
        project_root(self.broker.files(), path.as_ref())
    }

    /// The directory the project commands work in when run from `buffer`: the project of
    /// the buffer's file, or the file's directory when it is in no project. For a buffer
    /// without a file it is the project its workspace was opened for
    /// ([`Editor::open_project_workspace`]), or else the project of the process's working
    /// directory, or that directory itself.
    pub fn project_root(&self, buffer: BufferId) -> PathBuf {
        // A buffer of a host's: its project there, as the agent found it, or its directory
        // until then (spec/platform/remote-files.md#R86); never one here.
        if let crate::remote::FileName::Remote(dir) = self.default_directory_name(buffer) {
            self.remote_configure();
            let root = self.remote_project_of(&dir);
            return crate::remote::exec::process_dir(&crate::remote::FileName::Remote(root));
        }
        if self.buffer_file(buffer).is_none() {
            let workspace = self
                .buffer_workspace(buffer)
                .unwrap_or_else(|| self.current_workspace());
            if let Some(root) = self.pickers.workspace_projects.get(&workspace) {
                return root.clone();
            }
        }
        let dir = self.default_directory(buffer);
        self.project_of(&dir).unwrap_or(dir)
    }

    /// The name of the project `buffer` belongs to, for a mode line: the project of its
    /// file's directory (`None` when the file is in no project), or for a buffer without a
    /// file the project its workspace was opened for. The project of a directory is found
    /// once and kept for the editor's life.
    pub fn buffer_project_name(&self, buffer: BufferId) -> Option<String> {
        if self.buffer_file(buffer).is_none() {
            let workspace = self.buffer_workspace(buffer)?;
            return self
                .pickers
                .workspace_projects
                .get(&workspace)
                .map(|root| project_name(root));
        }
        self.buffer_project_dir(buffer)
            .map(|root| project_name(&root))
    }

    /// The project of the directory of `buffer`'s file ([`Editor::project_of`]), found once
    /// per directory and kept for the editor's life, so that a mode line can ask each frame.
    /// `None` for a buffer without a file and a file in no project.
    pub fn buffer_project_dir(&self, buffer: BufferId) -> Option<PathBuf> {
        let dir = self.buffer_file(buffer).and_then(Path::parent)?;
        let mut roots = self
            .pickers
            .project_names
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(root) = roots.get(dir) {
            return root.clone();
        }
        let root = self.project_of(dir);
        roots.insert(dir.to_owned(), root.clone());
        root
    }

    /// The kind of `buffer` as a mode line names it: its major mode's name (decision 0061;
    /// `Rust`, `Typst`, `Terminal`, `Web` for a web page, `Page` for a rendered one), else
    /// the kind of buffer it is, `Text` for another file and `Fundamental` for the rest.
    pub fn buffer_mode_name(&self, buffer: BufferId) -> &'static str {
        if let Some(name) = self.major_mode_name(buffer) {
            return name;
        }
        if self.is_terminal(buffer) {
            return "Terminal";
        }
        if self.is_web_page(buffer) {
            return "Web";
        }
        if self.page(buffer).is_some() || self.page_projection(buffer).is_some() {
            return "Page";
        }
        if self.pickers.exports.contains_key(&buffer) {
            return "Export";
        }
        // A mode name a Lisp package pushed for the buffer (decision 0186).
        if let Some(mode) = self.pushed_text("mode-name", buffer) {
            return mode;
        }
        let Some(path) = self.buffer_file(buffer) else {
            return "Fundamental";
        };
        // A package's mode: a helia entry is Typst to the highlighter, and helia-mode to
        // its owner (helia.el).
        if let Some(mode) = self.packages_mode_name(buffer) {
            return mode;
        }
        if let Some(language) = Language::of_path(path) {
            return language.name();
        }
        match path.extension().and_then(|e| e.to_str()) {
            Some("rkt") => "Racket",
            Some("toml") => "TOML",
            Some("json") => "JSON",
            Some("sh" | "bash" | "zsh") => "Shell",
            Some("py") => "Python",
            Some("js" | "mjs") => "JavaScript",
            Some("ts") => "TypeScript",
            Some("html" | "htm") => "HTML",
            Some("css") => "CSS",
            Some("yaml" | "yml") => "YAML",
            Some("c" | "h") => "C",
            Some("hs") => "Haskell",
            _ => "Text",
        }
    }

    /// The projects the editor knows, most recently used first: those a file was opened
    /// from and those named to `project-switch`.
    pub fn known_projects(&self) -> &[PathBuf] {
        &self.pickers.projects
    }

    /// The files opened, most recent first, at most [`RECENT_FILES_MAX`].
    pub fn recent_files(&self) -> &[PathBuf] {
        &self.pickers.recent_files
    }

    /// Remember `root` as a project.
    pub fn remember_project(&mut self, root: impl AsRef<Path>) {
        if remember(&mut self.pickers.projects, root.as_ref(), PROJECTS_MAX) {
            self.note_session_change();
        }
    }

    /// Replace the remembered projects and recent files, as when a session is restored.
    pub(crate) fn set_remembered(&mut self, recent_files: Vec<PathBuf>, projects: Vec<PathBuf>) {
        self.pickers.recent_files = recent_files;
        self.pickers.recent_files.truncate(RECENT_FILES_MAX);
        self.pickers.projects = projects;
        self.pickers.projects.truncate(PROJECTS_MAX);
    }

    /// A file was opened in `buffer` because somebody asked for it: it is the most recent
    /// file, and its project the most recent project.
    pub fn note_file_opened(&mut self, buffer: BufferId) {
        let Some(path) = self.buffer_file(buffer).map(Path::to_owned) else {
            return;
        };
        let mut changed = remember(&mut self.pickers.recent_files, &path, RECENT_FILES_MAX);
        // File prompts offer it first in its directory (decision 0200).
        if let Some(text) = path.to_str() {
            self.record_pick(crate::picks::FILES, text);
        }
        if let Some(root) = path.parent().and_then(|dir| self.project_of(dir)) {
            changed |= remember(&mut self.pickers.projects, &root, PROJECTS_MAX);
        }
        if changed {
            self.note_session_change();
        }
    }

    /// The file or directory at `from` is now at `to`: the recent files below it follow.
    pub(crate) fn recent_files_moved(&mut self, from: &Path, to: &Path) {
        let mut changed = false;
        for path in &mut self.pickers.recent_files {
            if let Ok(rest) = path.strip_prefix(from) {
                *path = match rest.as_os_str().is_empty() {
                    true => to.to_owned(),
                    false => to.join(rest),
                };
                changed = true;
            }
        }
        if changed {
            // A file moved over another recent file is listed once, where it was first.
            let mut seen = std::collections::HashSet::new();
            self.pickers
                .recent_files
                .retain(|path| seen.insert(path.clone()));
            self.note_session_change();
        }
    }

    /// `path` is the most recent file: a remote buffer's canonical name, as its text
    /// (spec/platform/remote-files.md#R86; read back by `open_file`, which takes it as a
    /// remote name).
    pub(crate) fn remember_recent_file(&mut self, path: PathBuf) {
        if remember(&mut self.pickers.recent_files, &path, RECENT_FILES_MAX) {
            self.note_session_change();
        }
    }

    /// The file at `path` is gone: it is no longer a recent file.
    pub(crate) fn recent_files_forget(&mut self, path: &Path) {
        let before = self.pickers.recent_files.len();
        self.pickers.recent_files.retain(|other| other != path);
        if self.pickers.recent_files.len() != before {
            self.note_session_change();
        }
    }

    pub(crate) fn pickers_forget_workspace(&mut self, workspace: NodeId) {
        self.pickers.workspace_projects.remove(&workspace);
    }

    // ----- opening a picker ----------------------------------------------------------------

    /// Open a picker with preview of `places` in files, each shown as its path relative to
    /// `root`, its line number and the text of the line (read off the editor's thread) or
    /// its note: a language server's references or diagnostics.
    pub fn pick_places(
        &mut self,
        root: PathBuf,
        prompt: String,
        places: Vec<FilePlace>,
    ) -> Result<(), WireError> {
        self.picker_open(root.clone(), prompt, Source::Places { root, places }, true)
    }

    /// Open a prompt whose candidates `source` finds in the background. With `preview`
    /// the window shows the selected candidate's place.
    pub(crate) fn picker_open(
        &mut self,
        root: PathBuf,
        prompt: String,
        source: Source,
        preview: bool,
    ) -> Result<(), WireError> {
        // A project's files are offered as most recently picked first (decisions 0049,
        // 0200) unless completions-sort says otherwise; lines, matches and places keep
        // their order.
        let list = matches!(source, Source::Files { .. })
            .then(|| format!("project-files:{}", root.display()));
        let sorted = self.completions_sort() == crate::minibuffer::CompletionsSort::Historical;
        let mut ask = Prompt::call(prompt, |ed, _| ed.picker_finish())
            .require_match(true)
            .dynamic()
            .category(Category::Picker)
            .preview(preview);
        if let Some(list) = &list {
            ask = ask.sorted_by_use(list.clone());
        }
        self.prompt(ask)?;
        let picks = list
            .filter(|_| sorted)
            .map(|list| self.pick_order(&list))
            .unwrap_or_default();
        let serial = self.minibuffer().map_or(0, crate::Minibuffer::serial);
        let job = Job::start(
            source,
            self.broker.processes().clone(),
            self.broker.files().clone(),
            self.broker.waker(),
            picks,
        );
        self.pickers.session = Some(Session {
            serial,
            root,
            job,
            generation: 0,
            applied: None,
            targets: Vec::new(),
            nodes: HashMap::new(),
            created: Vec::new(),
            chosen: None,
            accepted: false,
            other_window: false,
        });
        Ok(())
    }

    /// What the selected window shows now, for a preview to put back.
    pub(crate) fn preview_snapshot(&self) -> Snapshot {
        let buffer = self.current_buffer();
        Snapshot {
            buffer,
            point: self.buffer(buffer).map_or(0, crate::Buffer::point),
            start: self.window_start(self.selected_window()).unwrap_or(0),
        }
    }

    /// The prompt `serial` has just opened with a preview, over what `snapshot` says.
    pub(crate) fn preview_begin(&mut self, serial: u64, snapshot: Snapshot) {
        self.pickers.preview = Some(Preview {
            serial,
            buffer: snapshot.buffer,
            point: snapshot.point,
            start: snapshot.start,
            shown: None,
            accepted: false,
            created: Vec::new(),
            borrowed: Vec::new(),
        });
        self.set_window_peeking(true);
    }

    /// Read a file of the project at `root` in the minibuffer and open it.
    pub fn find_project_file(&mut self, root: impl AsRef<Path>) -> Result<(), WireError> {
        let root = root.as_ref().to_owned();
        let prompt = format!("Find file in {}: ", project_name(&root));
        self.picker_open(root.clone(), prompt, Source::Files { root }, true)
    }

    /// [`Editor::find_project_file`], opening the file in another window.
    pub fn find_project_file_other_window(
        &mut self,
        root: impl AsRef<Path>,
    ) -> Result<(), WireError> {
        let root = root.as_ref().to_owned();
        let prompt = format!("Find file in {} (other window): ", project_name(&root));
        self.picker_open(root.clone(), prompt, Source::Files { root }, true)?;
        if let Some(session) = self.picker_session() {
            session.other_window = true;
        }
        Ok(())
    }

    /// Read a regular expression in the minibuffer, search the files below `root` for it as
    /// it is typed, and go to the match that is chosen.
    pub fn search_directory(&mut self, root: impl AsRef<Path>) -> Result<(), WireError> {
        let root = root.as_ref().to_owned();
        let prompt = format!("Search {}: ", project_name(&root));
        let debounce = self.pickers.debounce;
        let source = Source::Search {
            root: root.clone(),
            debounce,
        };
        self.picker_open(root, prompt, source, true)
    }

    /// Read a line of the current buffer in the minibuffer and go to it.
    pub fn search_lines(&mut self) -> Result<(), WireError> {
        let buffer = self.current_buffer();
        let leaf = self.buf(buffer)?;
        // A rope is shared, not copied: the worker reads the text as it is now.
        let source = Source::Lines {
            rope: leaf.rope().clone(),
            from: leaf.line_of(leaf.point()),
        };
        self.picker_open(PathBuf::new(), "Go to line: ".to_owned(), source, true)
    }

    /// Read one of the definitions of the current buffer in the minibuffer and go to it
    /// (`consult-imenu`). The definitions are found by its language's rules
    /// ([`outline`]) on a worker thread; for a page they are its headings.
    pub fn imenu(&mut self) -> Result<(), WireError> {
        let buffer = self.current_buffer();
        if self.is_pdf(buffer) {
            return self.pdf_imenu(buffer);
        }
        if self.page_projection(buffer).is_some() || self.is_web_page(buffer) {
            return self.page_imenu(buffer);
        }
        let Some(language) = self.buffer_file(buffer).and_then(Language::of_path) else {
            self.set_message("No definitions to list in this kind of buffer");
            return Ok(());
        };
        let rope = self.buf(buffer)?.rope().clone();
        let source = Source::Outline { rope, language };
        self.picker_open(
            PathBuf::new(),
            "Go to definition: ".to_owned(),
            source,
            true,
        )
    }

    /// The headings of a page, as `page-outline` lists them: the elements whose role is
    /// heading, by the `elements` query. On a live web page there is no preview (the page
    /// would have to scroll and could not be put back), and choosing a heading also
    /// scrolls the page to it.
    fn page_imenu(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let headings = self.page_headings(buffer)?;
        let live = self.is_web_page(buffer);
        let mut nest = outline::Nest::default();
        let mut items = Vec::with_capacity(headings.len());
        let mut nodes = HashMap::new();
        for (node, level, line, text) in headings {
            items.push((nest.place(level, text), line));
            nodes.entry(line).or_insert(node);
        }
        let source = Source::Given { items };
        self.picker_open(PathBuf::new(), "Go to heading: ".to_owned(), source, !live)?;
        if let Some(session) = self.picker_session() {
            if live {
                session.nodes = nodes;
            }
        }
        Ok(())
    }

    /// The headings of the page in `buffer`: each one's element, level (`h2` is 2, a
    /// heading by its role alone is 1), line in the buffer's text and that line's text.
    fn page_headings(
        &self,
        buffer: BufferId,
    ) -> Result<Vec<(NodeId, usize, usize, String)>, WireError> {
        let answer = self.query_elements(
            buffer,
            None,
            &edom_protocol::ElementMatch::Role(vec!["heading".to_owned()]),
            &[],
            crate::lisp_queries::ELEMENTS_MAX as u64,
            None,
        )?;
        let leaf = self.buf(buffer)?;
        let mut headings = Vec::new();
        let Value::List(answer) = answer else {
            return Ok(headings);
        };
        let Some(Value::List(items)) = answer.first() else {
            return Ok(headings);
        };
        for item in items {
            let Value::List(fields) = item else { continue };
            let (Some(Value::Int(id)), Some(Value::Str(tag)), Some(Value::Int(start))) =
                (fields.first(), fields.get(1), fields.get(3))
            else {
                continue;
            };
            let start = usize::try_from(*start).unwrap_or(0).min(leaf.len_chars());
            let line = leaf.line_of(start);
            let text: String = leaf.rope().line(line).chars().take(200).collect();
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let level = tag
                .strip_prefix('h')
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| (1..=6).contains(n))
                .unwrap_or(1);
            headings.push((*id as NodeId, level, line, text.to_owned()));
        }
        Ok(headings)
    }

    /// Whether a picker prompt is open and shows all there is for its input: nothing is
    /// being listed, searched or matched for it any more.
    pub fn picker_settled(&self) -> bool {
        let Some(minibuffer) = self.minibuffer() else {
            return false;
        };
        let current = self.pickers.session.as_ref().is_some_and(|session| {
            session.serial == minibuffer.serial() && session.applied == Some(session.generation)
        });
        current && minibuffer.progress().is_some_and(|p| !p.running)
    }

    // ----- while the prompt is open --------------------------------------------------------

    fn picker_session(&mut self) -> Option<&mut Session> {
        let serial = self.minibuffer()?.serial();
        self.pickers
            .session
            .as_mut()
            .filter(|session| session.serial == serial)
    }

    /// The input of the picker's prompt has changed.
    pub(crate) fn picker_query(&mut self, input: &str) {
        if let Some(session) = self.picker_session() {
            session.generation = session.job.set_query(input);
        }
    }

    /// Take what the picker's threads have found. Called from
    /// [`Editor::poll_background`]. Returns whether there was anything.
    pub(crate) fn pickers_poll(&mut self) -> bool {
        let Some(session) = self.picker_session() else {
            return false;
        };
        let Some(update) = session.job.take() else {
            return false;
        };
        // For an input that has changed since: the result for the new one follows.
        if update.generation != session.generation {
            return false;
        }
        let reset = session.applied != Some(update.generation);
        session.applied = Some(update.generation);
        session.targets = update.targets;
        let serial = session.serial;
        let progress = Progress {
            matched: update.matched,
            total: update.total,
            running: update.running,
            note: update.note,
        };
        if !self.minibuffer_set_results(serial, update.candidates, progress, reset) {
            return false;
        }
        self.picker_preview();
        true
    }

    /// After every command: the selection may have moved.
    pub(crate) fn picker_after_command(&mut self) {
        if self.pickers.preview.is_some() {
            self.picker_preview();
        }
    }

    /// The place the selected candidate of the open prompt stands for.
    fn selected_place(&self) -> Option<Place> {
        let minibuffer = self.minibuffer()?;
        let at = minibuffer.selected()?;
        match minibuffer.category()? {
            Category::Picker => {
                let session = self.pickers.session.as_ref()?;
                if session.serial != minibuffer.serial() {
                    return None;
                }
                session.targets.get(at).cloned().map(Place::Target)
            }
            Category::Files { dir } => {
                let full = minibuffer.full(minibuffer.matched(at)?);
                Some(Place::File(self.expand_path(&full, dir)))
            }
            // A project's directory is not a place to show.
            Category::Buffers
            | Category::QualifiedBuffers
            | Category::Urls
            | Category::Commands
            | Category::Variables
            | Category::Packages
            | Category::Themes
            | Category::Workspaces
            | Category::Projects
            | Category::KillRing
            | Category::Faces
            | Category::Characters => None,
            // A file's bookmark is previewed at its line; a page's is not loaded for it.
            Category::Bookmarks => {
                let name = &minibuffer.matched(at)?.text;
                let (path, line) = self.preview_place(Category::Bookmarks, name)?;
                Some(Place::Target(Target::Match {
                    path: path.to_string_lossy().into_owned(),
                    line,
                    column: None,
                }))
            }
        }
    }

    /// Show the selected candidate's place in the window the prompt was opened from.
    fn picker_preview(&mut self) {
        let Some(serial) = self.minibuffer().map(crate::Minibuffer::serial) else {
            return;
        };
        if self
            .pickers
            .preview
            .as_ref()
            .is_none_or(|p| p.serial != serial)
        {
            return;
        }
        let place = self.selected_place();
        let root = match &self.pickers.session {
            Some(session) if session.serial == serial => session.root.clone(),
            _ => PathBuf::new(),
        };
        let Some(preview) = self.pickers.preview.as_mut() else {
            return;
        };
        if preview.shown == place {
            return;
        }
        preview.shown.clone_from(&place);
        let (buffer, point, start) = (preview.buffer, preview.point, preview.start);
        let shown = match place {
            Some(Place::Target(Target::Line(line))) => {
                Some((buffer, self.place_in(buffer, line, None)))
            }
            Some(Place::Target(Target::Match { path, line, column })) => printed_file(&root, &path)
                .and_then(|file| self.preview_buffer(&file))
                .map(|buffer| {
                    (
                        buffer,
                        self.place_in(buffer, line.saturating_sub(1), column),
                    )
                }),
            Some(Place::Target(Target::File(path))) => {
                printed_file(&root, &path).and_then(|file| self.preview_file(&file))
            }
            Some(Place::File(path)) => self.preview_file(&path),
            None => None,
        };
        // Nothing to show: what was there before the prompt.
        let (buffer, (point, start)) = shown.unwrap_or((buffer, (point, start)));
        self.window_peek(buffer, point, start);
        self.minibuffer_peek_origin(buffer);
    }

    /// A file shown by a preview: at its buffer's point, or at the top.
    fn preview_file(&mut self, path: &Path) -> Option<(BufferId, (usize, usize))> {
        let buffer = self.preview_buffer(path)?;
        let point = self.buffer(buffer)?.point();
        Some((buffer, self.place_at(buffer, point)))
    }

    /// The buffer to preview the file at `path` in: the one that visits it, or a new one.
    /// `None` when the file cannot be shown here: it is too large to read at once, cannot be
    /// read, or is open in another workspace.
    fn preview_buffer(&mut self, path: &Path) -> Option<BufferId> {
        if let Some(buffer) = self.find_file_buffer(path) {
            let elsewhere = self
                .buffer_workspace(buffer)
                .is_some_and(|workspace| workspace != self.current_workspace());
            if elsewhere {
                return None;
            }
            let point = self.buffer(buffer)?.point();
            let owner = self.point_owner(buffer);
            let preview = self.pickers.preview.as_mut()?;
            let known = buffer == preview.buffer
                || preview.created.contains(&buffer)
                || preview.borrowed.iter().any(|b| b.0 == buffer);
            if !known {
                preview.borrowed.push((buffer, point, owner));
            }
            return Some(buffer);
        }
        // A file not open yet is read for the prompt's opener, who may not be the owner: a
        // guarded package's `find-file` previews only what it may read with no question
        // (spec/security/principals.md#R58).
        // Another's preview reads the file it checked: the resolved path, opened without
        // following a link swapped in since (spec/security/principals.md#R67).
        // The preview is the opener's work, and its visit (the mode it gives the buffer,
        // the hooks that run) runs as the opener, not as whoever acts now (R49, R76).
        let opener = self
            .minibuffer
            .opened_by
            .clone()
            .unwrap_or(crate::principal::Principal::EDOM);
        let another = opener.is_guarded();
        let chain = self.minibuffer.opened_chain.clone();
        let path = self.prompt_opener_may_read(&opener, &chain, path)?;
        let metadata = self.broker.files().metadata(&path).ok()?;
        if metadata.kind == FileKind::Dir {
            // Another's preview would list what a link swapped in since names (R67).
            return (!another).then(|| self.preview_directory(&path)).flatten();
        }
        if metadata.kind != FileKind::File || metadata.len > PREVIEW_MAX_FILE_SIZE {
            return None;
        }
        self.read_no_follow = another;
        let visited = self.with_chain(opener, chain, |ed| ed.visit_file(&path));
        self.read_no_follow = false;
        let buffer = visited.ok()?;
        match self.pickers.preview.as_mut() {
            Some(preview) => preview.created.push(buffer),
            None => {
                let _ = self.remove_buffer(buffer);
                return None;
            }
        }
        Some(buffer)
    }

    /// The buffer to preview directory `dir` in: as the package that shows directories
    /// (dired) lists it. `None` without such a package, for a directory of more than
    /// [`PREVIEW_MAX_DIR_ENTRIES`], and for one it cannot list.
    fn preview_directory(&mut self, dir: &Path) -> Option<BufferId> {
        if self.remote_target(dir).ok()?.is_some() {
            return None;
        }
        let most = PREVIEW_MAX_DIR_ENTRIES;
        if self.broker.files().list(dir, most + 1).ok()?.len() > most {
            return None;
        }
        let before: Vec<(BufferId, usize)> = self
            .buffers()
            .into_iter()
            .filter_map(|id| Some((id, self.buffer(id)?.point())))
            .collect();
        let buffer = self
            .directory_buffer_in(self.current_workspace(), dir)
            .ok()?;
        let point = before.iter().find(|b| b.0 == buffer).map(|b| b.1);
        let owner = self.point_owner(buffer);
        let preview = self.pickers.preview.as_mut()?;
        let known = buffer == preview.buffer
            || preview.created.contains(&buffer)
            || preview.borrowed.iter().any(|b| b.0 == buffer);
        match point {
            _ if known => {}
            Some(point) => preview.borrowed.push((buffer, point, owner)),
            None => preview.created.push(buffer),
        }
        Some(buffer)
    }

    /// The position of `line` (from 0) and `column` (in bytes, from 1) in `buffer`, and
    /// where a window on it should start so that the line is in the middle; where it starts
    /// now if the line is on show already.
    fn place_in(&self, buffer: BufferId, line: usize, column: Option<usize>) -> (usize, usize) {
        let Some(leaf) = self.buffer(buffer) else {
            return (0, 0);
        };
        let line = line.min(leaf.len_lines().saturating_sub(1));
        let line_start = leaf.line_start(line);
        let mut point = line_start;
        if let Some(column) = column.and_then(|c| c.checked_sub(1)) {
            let text = leaf.rope().line(line);
            let bytes = column.min(text.len_bytes());
            // A column inside a character counts as the character.
            let chars = text.byte_to_char(bytes);
            point = (line_start + chars).min(leaf.line_end(line));
        }
        (point, self.start_for(buffer, line))
    }

    /// `point` in `buffer`, and where a window on it should start to show it, as
    /// [`Editor::place_in`] has it.
    fn place_at(&self, buffer: BufferId, point: usize) -> (usize, usize) {
        let Some(leaf) = self.buffer(buffer) else {
            return (0, 0);
        };
        let point = point.min(leaf.len_chars());
        (point, self.start_for(buffer, leaf.line_of(point)))
    }

    /// Where the selected window should start to show `line` of `buffer`: where it starts
    /// now if the line is on show, otherwise so that the line is in the middle.
    fn start_for(&self, buffer: BufferId, line: usize) -> usize {
        let Some(leaf) = self.buffer(buffer) else {
            return 0;
        };
        let window = self.selected_window();
        let lines = self.window_size(window).map_or(1, |(lines, _)| lines);
        let top = match self.window_buffer(window) == Some(buffer) {
            true => self.window_top_line(window),
            false => None,
        };
        match top {
            Some(top) if (top..top + lines).contains(&line) => leaf.line_start(top),
            _ => leaf.line_start(line.saturating_sub(lines / 2)),
        }
    }

    // ----- closing -------------------------------------------------------------------------

    /// The prompt is being accepted with `answer`: note what was chosen.
    pub(crate) fn picker_accepting(&mut self, answer: &str) {
        let Some(minibuffer) = self.minibuffer() else {
            return;
        };
        // The selected candidate, unless the input was accepted as typed and names another.
        let at = minibuffer
            .selected()
            .filter(|at| minibuffer.matched(*at).is_some_and(|c| c.text == answer))
            .or_else(|| {
                minibuffer
                    .candidates()
                    .iter()
                    .position(|c| c.text == answer)
            });
        let serial = minibuffer.serial();
        if let Some(session) = self.picker_session() {
            session.chosen = at.and_then(|at| session.targets.get(at)).cloned();
            session.accepted = true;
        }
        if let Some(preview) = self.pickers.preview.as_mut().filter(|p| p.serial == serial) {
            preview.accepted = true;
        }
    }

    /// The prompt is about to close, by being accepted or not: the window it was opened
    /// from shows what it showed before again.
    pub(crate) fn picker_before_close(&mut self) {
        let Some(serial) = self.minibuffer().map(crate::Minibuffer::serial) else {
            return;
        };
        let Some(preview) = self.pickers.preview.take_if(|p| p.serial == serial) else {
            return;
        };
        if self.buffer(preview.buffer).is_some() {
            self.window_peek(preview.buffer, preview.point, preview.start);
            self.minibuffer_peek_origin(preview.buffer);
        }
        for (buffer, point, owner) in preview.borrowed {
            self.restore_point(buffer, point, owner);
        }
        self.set_window_peeking(false);
        match self.picker_session() {
            Some(session) => session.created = preview.created,
            None if preview.accepted => self.pickers.leftover = preview.created,
            None => self.pickers.discard = preview.created,
        }
    }

    /// The prompt has closed. Its work stops; what its preview made goes, unless the
    /// prompt's action is still to come and may want it.
    pub(crate) fn picker_after_close(&mut self) {
        let discard = std::mem::take(&mut self.pickers.discard);
        self.remove_preview_buffers(&discard, None);
        let Some(session) = self.pickers.session.take() else {
            return;
        };
        self.set_window_peeking(false);
        if session.accepted {
            self.pickers.accepted = Some(Accepted {
                root: session.root,
                chosen: session.chosen,
                created: session.created,
                nodes: session.nodes,
                other_window: session.other_window,
            });
        } else {
            self.remove_preview_buffers(&session.created, None);
        }
        // Dropping the job stops its threads and kills its child.
    }

    /// The action of an accepted prompt has run: the buffers its preview made go, except
    /// the one that is now current.
    pub(crate) fn pickers_after_prompt_action(&mut self) {
        let leftover = std::mem::take(&mut self.pickers.leftover);
        let keep = self.current_buffer();
        self.remove_preview_buffers(&leftover, Some(keep));
    }

    fn remove_preview_buffers(&mut self, created: &[BufferId], keep: Option<BufferId>) {
        for buffer in created {
            if Some(*buffer) != keep && self.buffer(*buffer).is_some() {
                let _ = self.remove_buffer(*buffer);
            }
        }
    }

    /// The action of every picker prompt: go to what was chosen.
    fn picker_finish(&mut self) -> Result<AfterPrompt, WireError> {
        let Some(accepted) = self.pickers.accepted.take() else {
            return Ok(AfterPrompt::Done);
        };
        let result = match &accepted.chosen {
            Some(Target::File(path)) if accepted.other_window => {
                // A local name whose text looks remote was refused: the text is the name.
                let path = printed_file_or_error(&accepted.root, path)?
                    .display()
                    .to_string();
                match self.run_command_with_args(
                    "find-file-other-window",
                    None,
                    vec![Value::Str(path)],
                ) {
                    crate::KeyOutcome::Failed { error, .. } => Err(error),
                    _ => Ok(()),
                }
            }
            Some(Target::File(path)) => printed_file_or_error(&accepted.root, path)
                .and_then(|file| self.open_file(file))
                .map(|_| ()),
            Some(Target::Line(line)) => {
                let buffer = self.current_buffer();
                let went = self.go_to_place(buffer, *line, None);
                match accepted.nodes.get(line) {
                    Some(node) if went.is_ok() && self.is_web_page(buffer) => {
                        self.web_focus_node(*node)
                    }
                    _ => went,
                }
            }
            Some(Target::Match { path, line, column }) => {
                printed_file_or_error(&accepted.root, path)
                    .and_then(|file| self.open_file(file))
                    .and_then(|buffer| self.go_to_place(buffer, line.saturating_sub(1), *column))
            }
            None => Ok(()),
        };
        let keep = result.is_ok().then(|| self.current_buffer());
        self.remove_preview_buffers(&accepted.created, keep);
        result.map(|()| AfterPrompt::Done)
    }

    /// Put point of `buffer`, which the selected window shows, on `line` and `column`, with
    /// the line in the middle of the window unless it is on show already.
    fn go_to_place(
        &mut self,
        buffer: BufferId,
        line: usize,
        column: Option<usize>,
    ) -> Result<(), WireError> {
        let (point, start) = self.place_in(buffer, line, column);
        self.set_point(buffer, point)?;
        let window = self.selected_window();
        if self.window_buffer(window) == Some(buffer) {
            self.set_window_start(window, start)?;
        }
        Ok(())
    }

    // ----- prompts with a fixed list -------------------------------------------------------

    /// The known projects as candidates, most recent first.
    fn project_candidates(&self) -> Vec<Candidate> {
        self.pickers
            .projects
            .iter()
            .map(|root| Candidate::new(self.abbreviate_path(root)))
            .collect()
    }

    /// The directory a project prompt was answered with.
    fn answered_project(&mut self, answer: &str) -> Result<PathBuf, WireError> {
        if answer.trim().is_empty() {
            return Err(WireError::new(BAD_INPUT, "Empty project directory"));
        }
        // A directory typed in a buffer on a host is not read here (R163).
        let dir = self.directory_here(self.current_buffer(), "a project directory")?;
        let path = self.expand_path(answer.trim(), &dir);
        let is_dir = self
            .broker
            .files()
            .metadata(&path)
            .is_ok_and(|m| m.kind == FileKind::Dir);
        if !is_dir {
            return Err(WireError::new(
                FILE_ERROR,
                format!("{} is not a directory", self.abbreviate_path(&path)),
            ));
        }
        let root = self.project_of(&path).unwrap_or(path);
        self.remember_project(&root);
        Ok(root)
    }

    /// Go to the workspace named after the project at `root`, making it at the end of the
    /// row if there is none, and read one of the project's files to open there. Buffers
    /// without a file in that workspace belong to the project from then on.
    pub fn open_project_workspace(&mut self, root: impl AsRef<Path>) -> Result<(), WireError> {
        let root = root.as_ref();
        let name = project_name(root);
        let workspace = match self.find_workspace(&name) {
            Some(workspace) => workspace,
            None => {
                let workspace = self.create_workspace(self.workspace_count());
                if let Err(error) = self.rename_workspace(workspace, &name) {
                    let _ = self.close_workspace(workspace);
                    return Err(error);
                }
                workspace
            }
        };
        self.pickers
            .workspace_projects
            .insert(workspace, root.to_owned());
        self.switch_to_workspace(workspace)?;
        self.find_project_file(root)
    }
}

fn string_arg(inv: &Invocation) -> Result<Option<&str>, WireError> {
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
    }
}

/// Define the picker commands and their keys for when evil is off.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    ed.define_command(
        Command::new(
            "project-find-file",
            External,
            "Read a file of the current buffer's project in the minibuffer and open it. The files \
             are listed by ripgrep (rg --files), which leaves out hidden files and what ignore \
             files name, on a background thread, and matched there as the input changes; without \
             rg the directory is walked. Given a directory as an argument, lists that project.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x p f")])
        .run(|ed, inv| {
            let root = match string_arg(inv)? {
                Some(dir) => ed.answered_project(dir)?,
                None => ed.project_root(inv.buffer),
            };
            ed.find_project_file(root)
        }),
    );
    ed.define_command(
        Command::new(
            "project-find-file-other-window",
            External,
            "Like project-find-file, opening the file in another window: the least recently \
             selected other window, or a new one if the workspace has only one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 4 p f")])
        .run(|ed, inv| {
            let root = match string_arg(inv)? {
                Some(dir) => ed.answered_project(dir)?,
                None => ed.project_root(inv.buffer),
            };
            ed.find_project_file_other_window(root)
        }),
    );
    ed.define_command(
        Command::new(
            "project-search",
            External,
            "Read a regular expression in the minibuffer and search the current buffer's project \
             for it with ripgrep while it is typed. The matches are listed as path:line: text; \
             moving through them shows each in the window, and RET goes to the selected one. \
             Hidden files are searched; ignored files are not.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x p g"), (GLOBAL_LAYER, "M-s r")])
        .run(|ed, inv| {
            let root = match string_arg(inv)? {
                Some(dir) => ed.answered_project(dir)?,
                None => ed.project_root(inv.buffer),
            };
            ed.search_directory(root)
        }),
    );
    ed.define_command(
        Command::new(
            "search-directory",
            External,
            "Like project-search, in the directory of the current buffer's file and below.",
            here!(),
        )
        .keys(
            // M-s d is consult-find in consult's keys: an init file binds it (keys.md).
            &[],
        )
        .run(|ed, inv| {
            // On the host for a buffer of a host's (R95).
            let dir = ed.process_directory(inv.buffer);
            ed.search_directory(dir)
        }),
    );
    ed.define_command(
        Command::new(
            "search-lines",
            Local,
            "Read a line of the current buffer in the minibuffer, matching as the input changes, \
             and go to it. The lines start with the one point is on. Moving through them shows \
             each in the window; leaving the prompt without choosing puts point back.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-s l")])
        .run(|ed, _| ed.search_lines()),
    );
    ed.define_command(
        Command::new(
            "imenu",
            Local,
            "Read one of the definitions of the current buffer in the minibuffer and go to it, as \
             consult-imenu does. Definitions are found line by line by rules for Rust, Nix, Agda, \
             Lean, Typst, LaTeX, Emacs Lisp, Markdown and Org, nested by indentation or heading \
             level; on a page they are its headings. Moving through them shows each in the \
             window; leaving the prompt without choosing puts point back.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-g i")])
        .run(|ed, _| ed.imenu()),
    );
    ed.define_command(
        Command::new(
            "recent-files",
            External,
            "Read one of the files opened lately in the minibuffer, most recent first, and open \
             it. The list is kept in the session. Given a path as an argument, opens that file.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x C-r")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => {
                let dir = ed.default_directory(inv.buffer);
                let path = ed.expand_path(answer, &dir);
                if ed.broker.files().metadata(&path).is_err() {
                    ed.pickers.recent_files.retain(|other| *other != path);
                    ed.note_session_change();
                    return Err(WireError::new(
                        FILE_ERROR,
                        format!("{} is no longer there", ed.abbreviate_path(&path)),
                    ));
                }
                ed.open_file(path).map(|_| ())
            }
            None => {
                let current = ed.buffer_file(inv.buffer).map(Path::to_owned);
                let candidates: Vec<Candidate> = ed
                    .pickers
                    .recent_files
                    .iter()
                    .filter(|path| Some(*path) != current.as_ref())
                    .map(|path| Candidate::new(ed.abbreviate_path(path)))
                    .collect();
                if candidates.is_empty() {
                    ed.set_message("No recent files");
                    return Ok(());
                }
                let action = PromptAction::Command("recent-files".to_owned());
                let dir = ed.default_directory(inv.buffer);
                ed.prompt(
                    Prompt::new("Recent file: ", action)
                        .candidates(candidates)
                        .require_match(true)
                        .keep_order()
                        .category(Category::Files { dir })
                        .preview(true),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "project-switch",
            External,
            "Read a project in the minibuffer, one of those files were opened from or any \
             directory, and go on to read one of its files as project-find-file does. Given a \
             directory as an argument, does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x p p")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => {
                let root = ed.answered_project(answer)?;
                ed.find_project_file(root)
            }
            None => {
                let candidates = ed.project_candidates();
                let action = PromptAction::Command("project-switch".to_owned());
                ed.prompt(
                    Prompt::new("Switch to project: ", action)
                        .candidates(candidates)
                        .category(Category::Projects)
                        .keep_order(),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "project-workspace",
            External,
            "Read a project in the minibuffer and go to the workspace named after it, making the \
             workspace if there is none; then read one of the project's files to open there. \
             Given a directory as an argument, does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x p w")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => {
                let root = ed.answered_project(answer)?;
                ed.open_project_workspace(root)
            }
            None => {
                let candidates = ed.project_candidates();
                let action = PromptAction::Command("project-workspace".to_owned());
                ed.prompt(
                    Prompt::new("Project workspace: ", action)
                        .candidates(candidates)
                        .category(Category::Projects)
                        .keep_order(),
                )
            }
        }),
    );
    embark::install(ed);
}

/// edom's leader keys for the pickers (decision 0035). Called when evil defines its
/// layers.
pub(crate) fn bind_leader(ed: &mut Editor) {
    for (key, command) in [
        ("SPC SPC", "project-find-file"),
        ("SPC p f", "project-find-file"),
        ("SPC p p", "project-switch"),
        ("SPC s p", "project-search"),
        ("SPC s d", "search-directory"),
        ("SPC s s", "search-lines"),
        ("SPC s i", "imenu"),
        ("SPC f r", "recent-files"),
    ] {
        ed.bind_key_str(EVIL_LEADER_LAYER, key, command)
            .expect("leader binding is valid");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemFs;

    fn access(fs: &Arc<MemFs>) -> FileAccess {
        FileAccess::new(fs.clone())
    }

    #[test]
    fn the_nearest_version_control_directory_wins_over_any_marker() {
        let fs = Arc::new(MemFs::new());
        fs.add_dir("/work/repo/.git");
        fs.add_file("/work/repo/crates/a/Cargo.toml", "");
        fs.add_file("/work/repo/crates/a/src/lib.rs", "");
        fs.add_dir("/work/repo/vendor/dep/.jj");
        fs.add_file("/work/plain/flake.nix", "");
        fs.add_file("/work/plain/sub/pkg/package.json", "");
        fs.add_dir("/work/none/deep");
        let files = access(&fs);
        let root = |dir: &str| project_root(&files, Path::new(dir));

        // A crate inside a repository belongs to the repository.
        assert_eq!(root("/work/repo/crates/a/src"), Some("/work/repo".into()));
        assert_eq!(root("/work/repo"), Some("/work/repo".into()));
        // A repository inside a repository is its own project, jj or git alike.
        assert_eq!(
            root("/work/repo/vendor/dep/x"),
            Some("/work/repo/vendor/dep".into())
        );
        // Without version control the nearest marker decides.
        assert_eq!(
            root("/work/plain/sub/pkg/src"),
            Some("/work/plain/sub/pkg".into())
        );
        assert_eq!(root("/work/plain/sub"), Some("/work/plain".into()));
        assert_eq!(root("/work/none/deep"), None);
    }

    #[test]
    fn a_list_remembers_each_item_once_most_recent_first_up_to_its_limit() {
        let mut list = Vec::new();
        for name in ["/a", "/b", "/c", "/b"] {
            remember(&mut list, Path::new(name), 3);
        }
        assert_eq!(list, [Path::new("/b"), Path::new("/c"), Path::new("/a")]);
        assert!(!remember(&mut list, Path::new("/b"), 3), "already first");
        assert!(remember(&mut list, Path::new("/d"), 3));
        assert_eq!(list, [Path::new("/d"), Path::new("/b"), Path::new("/c")]);
    }
}
