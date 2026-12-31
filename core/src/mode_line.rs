//! What the mode line asks the core for that no one feature owns: a buffer's place among
//! the workspace's buffers, and the long job working for a buffer (decision 0021); the few
//! commands a click on a part of it runs that no feature had (decision 0022): `goto-line`,
//! `breadcrumb-jump` and `describe-mode`; and its segments (decision 0150).
//!
//! A **segment** is a piece of the mode line a feature shows, as doom-modeline's segments
//! are: its text, the face it is drawn in, an icon, and the command a click runs. The core
//! defines its own (a terminal's exit code, a page's zoom and blocker, the input method,
//! the minor modes' lighters, the project) and a package its (`vc`'s branch, `lsp`'s server
//! and diagnostics, `envrc`'s environment), each with where it goes and how long it stays
//! in a narrow window. The renderer draws whatever segments there are and knows none of
//! them.
//!
//! The engine reads these each frame, so nothing here does I/O or runs a program: it reads
//! what the features keep, and the workspace's buffers are listed again only after the tree
//! has changed.

use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::here;
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};
use crate::tree::NodeId;

/// A long job working for a buffer, for the line along the top of its mode line and the
/// text in it: Agda checking, a language server's work-done progress, a helia build.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModeLineJob {
    /// What it says it does: `checking Everything`, `indexing 62%`, `building`.
    pub text: String,
    /// How far it has come, in thousandths, when it says; `None` when it cannot tell.
    pub fraction: Option<u16>,
}

/// The buffers of the current workspace, kept until the tree changes.
#[derive(Default)]
pub(crate) struct ModeLineState {
    places: Mutex<Option<(NodeId, u64, Vec<BufferId>)>>,
    /// The segments defined ([`Editor::define_mode_line_segment`]).
    pub(crate) segments: Segments,
}

impl Editor {
    /// Where `buffer` is among the buffers `next-buffer` and `previous-buffer` (`s-j`,
    /// `s-k`) step through in the current workspace: its place, counting from 1, and how
    /// many there are. `None` for a buffer they do not reach (the minibuffer, another
    /// workspace's). Listed again only after the tree has changed.
    pub fn buffer_place_in_workspace(&self, buffer: BufferId) -> Option<(usize, usize)> {
        self.buffer_place_in(self.current_workspace(), buffer)
    }

    /// [`Editor::buffer_place_in_workspace`] in `workspace`, which need not be the current
    /// one: a window of another frame counts the buffers of the workspace it shows.
    pub fn buffer_place_in(&self, workspace: NodeId, buffer: BufferId) -> Option<(usize, usize)> {
        let buffers = self.buffer_cycle_in(workspace);
        let at = buffers.iter().position(|id| *id == buffer)?;
        Some((at + 1, buffers.len()))
    }

    /// The buffers `next-buffer` and `previous-buffer` step through in `workspace`, in
    /// their order. Listed again only after the tree has changed.
    pub fn buffer_cycle_in(&self, workspace: NodeId) -> Vec<BufferId> {
        let key = (workspace, self.tree.change_seq());
        let mut places = self
            .mode_line
            .places
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let fresh = places
            .as_ref()
            .is_some_and(|(workspace, seq, _)| (*workspace, *seq) == key);
        if !fresh {
            *places = Some((key.0, key.1, self.scoped_buffers(key.0)));
        }
        let (_, _, buffers) = places.as_ref().expect("just set");
        buffers.clone()
    }

    /// The named definitions around `pos` in `buffer`, outermost first, from its syntax
    /// tree (`["impl Editor", "fn terminal_wheel"]`). Empty for a buffer without one. The
    /// tree keeps the last answer, so asking again for the same place costs a comparison.
    pub fn breadcrumbs(&self, buffer: BufferId, pos: usize) -> Vec<String> {
        let Some(leaf) = self.buffer(buffer) else {
            return Vec::new();
        };
        match leaf.syntax() {
            Some(syntax) => syntax.crumbs(leaf.rope(), pos),
            None => Vec::new(),
        }
    }

    /// Where each of [`Editor::breadcrumbs`] at `pos` starts, outermost first.
    pub fn breadcrumb_starts(&self, buffer: BufferId, pos: usize) -> Vec<usize> {
        let Some(leaf) = self.buffer(buffer) else {
            return Vec::new();
        };
        match leaf.syntax() {
            Some(syntax) => syntax.crumb_starts(leaf.rope(), pos),
            None => Vec::new(),
        }
    }

    /// The long job working for `buffer`, if one is, as a package says: Agda checking its
    /// file, its language server's latest work, a helia build or sync; else the newest job
    /// reporting progress that is for no buffer in particular or for this one
    /// ([`crate::progress`]: a fetch, a version control job).
    pub fn buffer_job(&self, buffer: BufferId) -> Option<ModeLineJob> {
        self.packages_buffer_job(buffer)
            .or_else(|| self.progress_mode_line_job(buffer))
    }
}

/// The line number a `goto-line` was given: its prefix argument, or the text a prompt
/// read. `None` when it was given neither.
fn line_arg(inv: &Invocation) -> Result<Option<i64>, WireError> {
    if let Some(n) = inv.prefix_arg {
        return Ok(Some(n));
    }
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Int(n)) => Ok(Some(*n)),
        Some(Value::Str(text)) => text
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| WireError::new(BAD_INPUT, format!("Not a line number: {text}"))),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("goto-line takes a line number, not {other:?}"),
        )),
    }
}

/// Define the commands of the mode line's parts that no feature has.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "goto-line",
            Effect::Local,
            "Go to the start of a line, counting from 1: the prefix argument, or a number read \
             in the minibuffer. A number past the end goes to the last line.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-g g"), (GLOBAL_LAYER, "M-g M-g")])
        .run(|ed, inv| match line_arg(inv)? {
            Some(line) => {
                let leaf = ed.buf(inv.buffer)?;
                let last = leaf.len_lines().saturating_sub(1);
                let line = usize::try_from(line.max(1) - 1).unwrap_or(0).min(last);
                let start = leaf.line_start(line);
                ed.set_point(inv.buffer, start)
            }
            None => {
                let action = PromptAction::Command("goto-line".to_owned());
                ed.prompt(Prompt::new("Goto line: ", action))
            }
        }),
    );
    ed.define_command(
        Command::new(
            "breadcrumb-jump",
            Effect::Local,
            "Go to the start of one of the definitions around point that the mode line's \
             breadcrumbs name: the prefix argument's, counting from 1 at the outermost; without \
             one, the innermost.",
            here!(),
        )
        .run(|ed, inv| {
            let point = ed.buf(inv.buffer)?.point();
            let starts = ed.breadcrumb_starts(inv.buffer, point);
            let index = match inv.prefix_arg {
                Some(n) => usize::try_from(n - 1).ok(),
                None => starts.len().checked_sub(1),
            };
            let start = index.and_then(|index| starts.get(index)).copied();
            let start = start
                .ok_or_else(|| WireError::new(BAD_INPUT, "No such definition around point"))?;
            ed.set_point(inv.buffer, start)
        }),
    );
    ed.define_command(
        Command::new(
            "describe-mode",
            Effect::Pure,
            "Show in *Help* what kind of buffer this is, which keymap layers its keys come \
             from, highest precedence first, and the keys of each but the global one. C-h k says \
             what one key does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-h m")])
        .run(|ed, inv| {
            let page = ed.describe_mode_page(inv.buffer);
            ed.show_help(page)
        }),
    );
    define_core_segments(ed);
}

// ----- segments (decision 0150) --------------------------------------------------------------

/// Where a segment goes: after the buffer's name, directory and host (the left end), or in
/// the right end before the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentPlace {
    Left,
    Right,
}

/// What a segment shows in one buffer's mode line: a piece of text, the face it is drawn
/// in, an icon before it, and the command a click on it runs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SegmentText {
    pub text: String,
    /// A face's name ([`crate::faces`]): `mode-line-error`, a package's own.
    pub face: Option<String>,
    /// An icon `ui.css` draws before the text: `branch`.
    pub icon: Option<&'static str>,
    /// The command a click runs, and its prefix argument.
    pub command: Option<(String, Option<i64>)>,
}

impl SegmentText {
    pub fn new(text: impl Into<String>) -> SegmentText {
        SegmentText {
            text: text.into(),
            face: None,
            icon: None,
            command: None,
        }
    }

    pub fn face(mut self, face: impl Into<String>) -> SegmentText {
        self.face = Some(face.into());
        self
    }

    pub fn icon(mut self, icon: &'static str) -> SegmentText {
        self.icon = Some(icon);
        self
    }

    /// A click runs `command`.
    pub fn command(mut self, command: impl Into<String>) -> SegmentText {
        self.command = Some((command.into(), None));
        self
    }

    /// A click runs `command` with the prefix argument `prefix`.
    pub fn command_with_prefix(mut self, command: impl Into<String>, prefix: i64) -> SegmentText {
        self.command = Some((command.into(), Some(prefix)));
        self
    }
}

/// What a segment shows for a buffer: none, one or several pieces.
pub type SegmentFn = Arc<dyn Fn(&Editor, BufferId) -> Vec<SegmentText> + Send + Sync>;

/// A segment of the mode line, as doom-modeline's segments: the core's and the packages'
/// alike ([`Editor::define_mode_line_segment`]).
#[derive(Clone)]
pub struct ModeLineSegment {
    /// Its name, unique: `vc`, `lsp`, `envrc`, `project`.
    pub name: &'static str,
    pub place: SegmentPlace,
    /// Where it goes among those of its place: lower first.
    pub order: i32,
    /// How long it stays in a narrow window: lower goes first (decision 0022's order:
    /// version control 20, the project 30, most of the right end 40, diagnostics 110).
    pub priority: i32,
    pub show: SegmentFn,
}

impl ModeLineSegment {
    pub fn new(
        name: &'static str,
        place: SegmentPlace,
        order: i32,
        priority: i32,
        show: SegmentFn,
    ) -> ModeLineSegment {
        ModeLineSegment {
            name,
            place,
            order,
            priority,
            show,
        }
    }
}

/// One piece of a segment as a buffer's mode line shows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShownSegment {
    /// The segment's name, and which of its pieces this is: what a click names.
    pub name: &'static str,
    pub index: usize,
    pub place: SegmentPlace,
    pub priority: i32,
    pub text: SegmentText,
}

/// The segments defined, each with the package that defined it (`None`: the core's).
#[derive(Default)]
pub(crate) struct Segments {
    defined: Vec<(Option<&'static str>, ModeLineSegment)>,
}

impl Segments {
    pub(crate) fn forget_package(&mut self, key: &str) {
        self.defined.retain(|(owner, _)| *owner != Some(key));
    }
}

impl Editor {
    /// Define a segment of the mode line for the package whose code runs now, or for the
    /// core: shown while the package is enabled. One of the same name and owner is
    /// replaced; a name another owner (the core or another package) defined is refused,
    /// said in `*Messages*`, so that a package cannot take away a segment it did not define.
    pub fn define_mode_line_segment(&mut self, segment: ModeLineSegment) {
        let owner = self.packages.recording();
        let taken = self
            .mode_line
            .segments
            .defined
            .iter()
            .find(|(by, s)| s.name == segment.name && *by != owner)
            .map(|(by, _)| *by);
        if let Some(by) = taken {
            let who = owner.unwrap_or("the core");
            let by = match by {
                Some(package) => format!("{package} defined it"),
                None => "the core defined it".to_owned(),
            };
            self.log_message(&format!(
                "{who} may not define mode-line segment {}: {by}",
                segment.name
            ));
            return;
        }
        let segments = &mut self.mode_line.segments.defined;
        segments.retain(|(_, s)| s.name != segment.name);
        segments.push((owner, segment));
    }

    /// What the segments show in `buffer`'s mode line: the left ones, then the right, each
    /// place in order. Asked each frame: a segment reads what its feature keeps.
    pub fn mode_line_segments(&self, buffer: BufferId) -> Vec<ShownSegment> {
        let mut defined: Vec<&ModeLineSegment> = self
            .mode_line
            .segments
            .defined
            .iter()
            .map(|(_, s)| s)
            .collect();
        // Stable: equal orders keep the order they were defined in.
        defined.sort_by_key(|s| (s.place == SegmentPlace::Right, s.order));
        let mut shown = Vec::new();
        for segment in defined {
            for (index, mut text) in (segment.show)(self, buffer).into_iter().enumerate() {
                // See spec/engine/faces-themes#R80.
                // Whoever defined the segment, its text has no format characters and no
                // controls but newlines (drawn as a mark).
                if text
                    .text
                    .chars()
                    .any(|c| crate::unicode::hides_text(c) || (c.is_control() && c != '\n'))
                {
                    text.text = clean_piece(&text.text);
                }
                if text.text.is_empty() {
                    continue;
                }
                shown.push(ShownSegment {
                    name: segment.name,
                    index,
                    place: segment.place,
                    priority: segment.priority,
                    text,
                });
            }
        }
        shown
    }

    /// The command a click on piece `index` of segment `name` of `buffer`'s mode line runs.
    pub fn mode_line_segment_command(
        &self,
        buffer: BufferId,
        name: &str,
        index: usize,
    ) -> Option<(String, Option<i64>)> {
        let (_, segment) = self
            .mode_line
            .segments
            .defined
            .iter()
            .find(|(_, s)| s.name == name)?;
        (segment.show)(self, buffer).into_iter().nth(index)?.command
    }

    /// The command a click on part `part` the core draws of `buffer`'s mode line runs, as a
    /// package says ([`crate::package::service::ModeLineClick`]): `dir` is dired's.
    pub fn packages_mode_line_click(
        &self,
        buffer: BufferId,
        part: &str,
    ) -> Option<(String, Option<i64>)> {
        self.providers_of::<crate::package::service::ModeLineClick>()
            .into_iter()
            .find_map(|(_, f)| f(self, buffer, part))
    }
}

/// `text` on one line: a newline drawn as `⏎`.
/// The most characters of an extension's badge the mode line shows (R79).
const BADGE_SHOWN: usize = 16;

/// The most characters of a badge the editor keeps, as received (R79).
pub(crate) const BADGE_KEPT: usize = 1024;

/// The most characters of the `project` segment (R81).
const PROJECT_SHOWN: usize = 64;

/// A segment's piece without format characters, controls but newline as spaces (R80).
fn clean_piece(text: &str) -> String {
    text.chars()
        .filter(|c| !crate::unicode::hides_text(*c))
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}

fn one_line(text: &str) -> String {
    text.replace('\n', "\u{23ce}")
}

/// How many characters of an extension's name its badge shows.
const EXTENSION_NAME_MAX: usize = 10;

/// Whether `buffer` is a page: its bar says what it is, and the parts of a file's buffer
/// (its environment, its minor modes) are not shown.
fn is_page(ed: &Editor, buffer: BufferId) -> bool {
    ed.page(buffer).is_some()
}

/// The core's segments: a terminal's connection and last exit code; a page's history
/// marks, zoom, blocker, profile and extensions' badges; the input method, the line
/// endings, the minor modes' lighters and the project.
fn define_core_segments(ed: &mut Editor) {
    use SegmentPlace::Right;
    let segment = |name, order, priority, show: fn(&Editor, BufferId) -> Vec<SegmentText>| {
        ModeLineSegment::new(name, Right, order, priority, Arc::new(show))
    };
    let segments = [
        // A remote terminal's connection while it is not up.
        segment("terminal-link", 10, 40, |ed, b| {
            let text = match ed.terminal_link_state(b) {
                Some(crate::LinkState::Connecting) => "connecting",
                Some(crate::LinkState::Disconnected(_)) => "disconnected",
                Some(crate::LinkState::Connected) | None => return Vec::new(),
            };
            vec![SegmentText::new(text).command("terminal-reconnect")]
        }),
        // A terminal's last nonzero exit code, while nothing runs.
        segment("terminal-exit", 20, 40, |ed, b| {
            if ed.terminal_running_command(b).is_some() {
                return Vec::new();
            }
            match ed.terminal_last_command(b) {
                Some((_, Some(code))) if code != 0 => {
                    vec![SegmentText::new(format!("exit {code}"))]
                }
                _ => Vec::new(),
            }
        }),
        // A page's back and forward marks.
        segment("history-marks", 30, 40, |ed, b| {
            let Some((back, forward)) = ed.page_can_go(b) else {
                return Vec::new();
            };
            let marks: String = [(back, '\u{2039}'), (forward, '\u{203A}')]
                .into_iter()
                .filter_map(|(can, mark)| can.then_some(mark))
                .collect();
            vec![SegmentText::new(marks)]
        }),
        // A page's zoom when it is not 100%, a PDF's.
        segment("zoom", 50, 40, |ed, b| {
            let mut out = Vec::new();
            if let Some(zoom) = ed.web_zoom(b).filter(|zoom| *zoom != 100) {
                out.push(SegmentText::new(format!("{zoom}%")).command("web-zoom-reset"));
            }
            if let Some(zoom) = ed.pdf_zoom_line(b) {
                out.push(SegmentText::new(zoom).command("pdf-fit-width"));
            }
            out
        }),
        segment("blocker", 60, 40, |ed, b| {
            ed.blocker_mode_line(b)
                .map(|state| SegmentText::new(state).command("blocker-status"))
                .into_iter()
                .collect()
        }),
        // The profile a page's cookies and site data belong to, unless `default` (WV-0025).
        segment("web-profile", 70, 40, |ed, b| {
            let profile = ed.web_profile(b);
            match profile == crate::DEFAULT_PROFILE {
                true => Vec::new(),
                false => vec![SegmentText::new(profile).command("web-switch-profile")],
            }
        }),
        // The badges of the extensions that run on a page: the extension's first word and
        // the badge's text, as Safari's toolbar shows them by the extension's icon.
        segment("web-extensions", 80, 40, |ed, b| {
            if !is_page(ed, b) {
                return Vec::new();
            }
            let mut out = Vec::new();
            for (name, badge) in ed.web_extension_badges(b) {
                // See spec/engine/faces-themes#R79.
                // Cleaned and cut: an extension chooses its badge and its name.
                let badge = crate::unicode::shown_name(&badge, BADGE_SHOWN);
                if badge.is_empty() {
                    continue;
                }
                let cleaned = crate::unicode::shown_name(&name, usize::MAX);
                let short: String = cleaned
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(EXTENSION_NAME_MAX)
                    .collect();
                out.push(
                    SegmentText::new(format!("{short} {badge}")).command("web-extension-popup"),
                );
            }
            out
        }),
        // The input method, as doom-modeline's `input-method` segment shows it: its title.
        segment("input-method", 100, 40, |ed, b| {
            ed.input_method_of(b)
                .map(|method| {
                    SegmentText::new(ed.input_method_title(method))
                        .command(crate::TOGGLE_INPUT_METHOD)
                })
                .into_iter()
                .collect()
        }),
        // The encoding is always UTF-8; the line endings are said when they are not LF.
        segment("line-endings", 110, 40, |ed, b| {
            match ed.buffer_line_ending(b) == Some(crate::LineEnding::Crlf) {
                true => vec![SegmentText::new("CRLF")],
                false => Vec::new(),
            }
        }),
        // The minor modes on, by their lighters, as Emacs's mode line names them (decision
        // 0079): soft wrapping (`Wrap`) and filling (`Fill`) first, then the others;
        // `mode-line-collapse-minor-modes` hides some behind one `…`.
        segment("minor-modes", 120, 40, |ed, b| {
            if is_page(ed, b) {
                return Vec::new();
            }
            let (lighters, hidden) = ed.mode_line_lighters(b);
            let on = |mode: &str| lighters.iter().any(|(m, _)| *m == mode);
            let mut out = Vec::new();
            if ed.visual_line_mode(b) && on("visual-line-mode") {
                out.push(SegmentText::new("Wrap").command("visual-line-mode"));
            }
            if ed.auto_fill(b) && on("auto-fill-mode") {
                out.push(SegmentText::new("Fill").command("auto-fill-mode"));
            }
            // Says which minor modes are on, the hidden ones too.
            for (mode, lighter) in &lighters {
                if !matches!(*mode, "visual-line-mode" | "auto-fill-mode") {
                    out.push(SegmentText::new(one_line(lighter)).command("describe-mode"));
                }
            }
            if hidden {
                out.push(SegmentText::new("\u{2026}").command("describe-mode"));
            }
            out
        }),
        // See spec/engine/faces-themes#R81.
        // A directory's name is whoever made the directory's: cleaned and cut to 64.
        segment("project", 150, 30, |ed, b| {
            ed.buffer_project_name(b)
                .map(|project| crate::unicode::shown_name(&project, PROJECT_SHOWN))
                .filter(|project| !project.is_empty())
                .map(|project| SegmentText::new(project).command("project-switch"))
                .into_iter()
                .collect()
        }),
    ];
    for segment in segments {
        ed.define_mode_line_segment(segment);
    }
}
