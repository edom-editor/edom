//! The session: what of the editor survives a restart.
//!
//! A [`SavedSession`] holds the row of workspaces, each with its buffers, their order, and
//! its windows. [`Editor::session`] takes one from the editor, [`Editor::restore_session`]
//! rebuilds the workspaces from one, and [`Editor::save_session`] and
//! [`Editor::load_session`] write and read it as text through the editor's file access. The
//! text is s-expressions in the syntax of the wire protocol, laid out for reading.
//!
//! Restoring never fails as a whole: what cannot be brought back is left out and said. No
//! page is fetched on the editor's thread: a page buffer comes back empty and is fetched
//! in the background when a window first shows it. Nothing here reads a clock or touches
//! the disk unless called. See docs/design/decisions/workspaces.md.

use std::path::Path;

use edom_protocol::{BufferId, Sexp, WireError};

use crate::editor::Editor;
pub use crate::evil::marks::SavedMark;
use crate::files::FILE_ERROR;
use crate::font::FontSetting;
use crate::frame::ScreenRect;
use crate::fs::FsErrorKind;
use crate::theme::SavedTheme;
use crate::tree::{NodeId, Tree};
use crate::window::Axis;
use crate::workspace::Workspace;

/// The version of the session format this build writes. A file with a higher version is
/// not read.
pub const SESSION_VERSION: i64 = 1;
/// The text of a buffer without a file is kept in the session up to this many bytes.
pub const SESSION_TEXT_LIMIT: usize = 256 * 1024;
/// A session file larger than this is not read.
pub const SESSION_FILE_LIMIT: u64 = 16 * 1024 * 1024;

const SCRATCH: &str = "*scratch*";

/// What of the editor survives a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSession {
    /// The workspaces in the order of the row.
    pub workspaces: Vec<SavedWorkspace>,
    /// The place of the current workspace in the row.
    pub current: usize,
    /// The frames (WIN-0018): for each, the place in the row of the workspace it shows and
    /// where it was on the screen. The one that shows `current` had the keyboard. Empty in
    /// a file written before frames, which comes back in one frame.
    pub frames: Vec<SavedFrame>,
    /// The files opened lately, most recent first ([`Editor::recent_files`]).
    pub recent_files: Vec<String>,
    /// The projects known, most recent first ([`Editor::known_projects`]).
    pub projects: Vec<String>,
    /// The theme chosen ([`Editor::theme_chosen`]) and the light and dark themes `auto`
    /// follows. Each is left out of the text when it is the default.
    pub theme: SavedTheme,
    /// The font ([`Editor::font`]), when it is not the default.
    pub font: Option<SavedFont>,
    /// The global vim marks (`mA` to `mZ`), by file, line and column (EV-0020).
    pub marks: Vec<SavedMark>,
    /// The input method `C-\` turns on (`default-input-method`), by name: the one last
    /// chosen with `set-input-method`.
    pub input_method: Option<String>,
    /// The hosts `terminal-remote` reached, most recent first (TERM-0041): the only thing
    /// about remote sessions edom keeps on this machine besides the sessions' ids.
    pub remote_hosts: Vec<String>,
}

/// A frame as the session keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFrame {
    /// The place in the row of the workspace it shows.
    pub workspace: usize,
    /// Where it was on the screen, if its host had said.
    pub rect: Option<ScreenRect>,
}

impl SavedFrame {
    fn to_sexp(&self) -> Sexp {
        let rect = self.rect.map(|r| {
            tagged(
                "rect",
                [
                    Sexp::Int(i64::from(r.x)),
                    Sexp::Int(i64::from(r.y)),
                    Sexp::Int(i64::from(r.width)),
                    Sexp::Int(i64::from(r.height)),
                ],
            )
        });
        tagged(
            "frame",
            std::iter::once(tagged("workspace", [int(self.workspace)])).chain(rect),
        )
    }

    fn from_items(items: &[Sexp]) -> SavedFrame {
        let rect = field(items, "rect").and_then(|rest| match rest {
            [x, y, w, h] => Some(ScreenRect {
                x: i32::try_from(x.as_int()?).ok()?,
                y: i32::try_from(y.as_int()?).ok()?,
                width: u32::try_from(w.as_int()?).ok()?,
                height: u32::try_from(h.as_int()?).ok()?,
            }),
            _ => None,
        });
        SavedFrame {
            workspace: number(items, "workspace"),
            rect,
        }
    }
}

/// The font as the session keeps it: the size in tenths of a point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFont {
    pub family: Option<String>,
    pub tenths: u32,
    pub weight: u16,
    pub line_spacing: u16,
}

impl SavedFont {
    fn of(font: &FontSetting) -> SavedFont {
        SavedFont {
            family: font.family.clone(),
            tenths: (font.points * 10.0).round() as u32,
            weight: font.weight,
            line_spacing: font.line_spacing,
        }
    }

    fn setting(&self) -> FontSetting {
        FontSetting {
            family: self.family.clone(),
            points: self.tenths as f32 / 10.0,
            weight: self.weight,
            line_spacing: self.line_spacing,
        }
    }

    fn to_sexp(&self) -> Sexp {
        tagged(
            "font",
            self.family
                .as_deref()
                .map(|f| tagged("family", [Sexp::str(f)]))
                .into_iter()
                .chain([
                    tagged("size", [int(self.tenths as usize)]),
                    tagged("weight", [int(usize::from(self.weight))]),
                    tagged("line-spacing", [int(usize::from(self.line_spacing))]),
                ]),
        )
    }

    fn from_items(items: &[Sexp]) -> Option<SavedFont> {
        let default = FontSetting::default();
        let num = |tag: &str| {
            field(items, tag)
                .and_then(|v| v.first())
                .and_then(Sexp::as_int)
        };
        Some(SavedFont {
            family: string(items, "family").map(str::to_owned),
            tenths: num("size")
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or((default.points * 10.0) as u32),
            weight: num("weight")
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default.weight),
            line_spacing: num("line-spacing")
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(0),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedWorkspace {
    /// The name it was given, if any.
    pub name: Option<String>,
    /// Index of the untouched scratch buffer created with this workspace, if still present.
    pub placeholder: Option<usize>,
    /// Its buffers in the order they were created.
    pub buffers: Vec<SavedBuffer>,
    /// Indices into `buffers`: the buffers that have been current, most recent first.
    pub recent: Vec<usize>,
    pub windows: SavedLayout,
    /// Which window is selected, counting the windows from the top left.
    pub selected: usize,
    /// The buffers of other workspaces its windows may show as guests (WIN-0020): each the
    /// index of the workspace in the session and of the buffer among its `buffers`. A
    /// window shows guest `g` as buffer `buffers.len() + g`, which a build without guests
    /// takes for a buffer that was not restored.
    pub guests: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedBuffer {
    pub name: String,
    pub content: SavedContent,
    /// The buffer's point.
    pub point: usize,
    /// The profile of a web page that is not in the `default` one (WV-0025).
    pub profile: Option<String>,
    /// A terminal's session in the daemon of terminal sessions, attached again on
    /// restore while it runs (TERM-0031).
    pub ptyd: Option<String>,
    /// The host whose daemon has that session, for a terminal on another machine
    /// (TERM-0041); `None` for this machine's.
    pub host: Option<String>,
    /// The buffer's own vim marks (`ma` to `mz`) and their positions.
    pub marks: Vec<(char, usize)>,
    /// Its text modes, where they are not what the buffer starts with.
    pub modes: SavedModes,
}

/// A buffer's `visual-line-mode`, `auto-fill-mode`, fill column and `visual-fill-column`
/// settings, each kept only when it differs from what the buffer gets when its file is
/// visited (EN-0007, EV-0022, EN-0008).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SavedModes {
    pub visual_line: Option<bool>,
    pub auto_fill: Option<bool>,
    pub fill_column: Option<usize>,
    /// `visual-fill-column-mode`, its width and its centring (EN-0008).
    pub visual_fill: Option<bool>,
    pub visual_fill_width: Option<usize>,
    pub visual_fill_center: Option<bool>,
    /// `display-line-numbers-mode`, where the buffer's own differs from the global mode's
    /// (EN-0018).
    pub line_numbers: Option<bool>,
}

impl SavedModes {
    fn is_empty(&self) -> bool {
        *self == SavedModes::default()
    }

    fn to_sexp(self) -> Sexp {
        let flag = |name: &str, on: Option<bool>| on.map(|on| tagged(name, [int(usize::from(on))]));
        tagged(
            "modes",
            flag("visual-line", self.visual_line)
                .into_iter()
                .chain(flag("auto-fill", self.auto_fill))
                .chain(self.fill_column.map(|n| tagged("fill-column", [int(n)])))
                .chain(flag("visual-fill", self.visual_fill))
                .chain(
                    self.visual_fill_width
                        .map(|n| tagged("visual-fill-width", [int(n)])),
                )
                .chain(flag("visual-fill-center", self.visual_fill_center))
                .chain(flag("line-numbers", self.line_numbers)),
        )
    }

    fn from_items(items: &[Sexp]) -> SavedModes {
        let flag = |name: &str| field(items, name).map(|_| number(items, name) != 0);
        SavedModes {
            visual_line: flag("visual-line"),
            auto_fill: flag("auto-fill"),
            fill_column: field(items, "fill-column")
                .map(|_| number(items, "fill-column"))
                .filter(|n| *n > 0),
            visual_fill: flag("visual-fill"),
            visual_fill_width: field(items, "visual-fill-width")
                .map(|_| number(items, "visual-fill-width"))
                .filter(|n| *n > 0),
            visual_fill_center: flag("visual-fill-center"),
            line_numbers: flag("line-numbers"),
        }
    }
}

/// What brings a buffer back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedContent {
    /// The file it visits. Unsaved changes are not kept.
    File(String),
    /// The URL of the page it shows.
    Page(String),
    /// The text of a buffer without a file.
    Text(String),
    /// A buffer without a file whose text was over [`SESSION_TEXT_LIMIT`]: it comes back
    /// empty.
    TooLarge,
    /// A terminal, by the directory its shell was in: it comes back as a new shell there,
    /// without its contents.
    Terminal(String),
    /// A dired buffer, by its directory: it is listed again, without its marks.
    Directory(String),
    /// A buffer of a kind this build does not know, read from a session a newer build
    /// wrote. It holds its place, so the indices that name the buffers after it (`recent`,
    /// a window's `buffer`, other workspaces' `guests`) still name the right ones; it is
    /// not restored.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedLayout {
    Window(SavedWindow),
    Split {
        axis: Axis,
        /// Each child with its share of the split in millionths.
        children: Vec<(u32, SavedLayout)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedWindow {
    /// An index into the workspace's buffers.
    pub buffer: usize,
    pub point: usize,
    /// Where the first line shown starts.
    pub start: usize,
}

/// What [`Editor::load_session`] did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionLoad {
    /// Whether the editor's workspaces were replaced by the file's.
    pub restored: bool,
    /// The file was written by a newer version and was not read. Saving over it would lose
    /// what that version knew.
    pub newer_version: bool,
    /// The file could not be read or understood and was moved aside to this name, so that
    /// the next save does not replace it (FILES-0017).
    pub moved_aside: Option<std::path::PathBuf>,
    /// The file could not be read or understood and could not be moved aside either: it
    /// must not be saved over.
    pub keep_file: bool,
    /// What could not be brought back, and why. Also shown as the echo-area message.
    pub notes: Vec<String>,
}

/// The editor's session state.
#[derive(Debug, Default)]
pub(crate) struct SessionState {
    /// Counts the changes that are noted where they happen.
    changes: u64,
    /// [`Editor::session_generation`] when the session was last saved or loaded.
    saved: Option<u64>,
    /// Restored page buffers that have not been fetched yet.
    lazy_pages: Vec<BufferId>,
    /// Why automatic saving is paused, if it is: an internal error was caught, and what
    /// the editor holds may be half changed (SHELL-0002).
    paused: Option<String>,
    /// Safe mode (SHELL-0003), if this run is in it.
    safe_mode: Option<SafeMode>,
    /// The session file of this run, for `session-restore`.
    file: Option<std::path::PathBuf>,
    /// Buffers of the session that were not restored this run, each with its workspace:
    /// kept as they were for the next save (FILES-0017).
    kept: Vec<(NodeId, SavedBuffer)>,
}

/// Why a run is in safe mode, and whether its session has been brought back since.
#[derive(Debug, Clone)]
struct SafeMode {
    why: String,
    restored: bool,
}

/// Why a buffer of a session was not restored, and whether it stays in the session.
struct NotRestored {
    why: String,
    keep: bool,
}

// ----- text ------------------------------------------------------------------------------------

pub(crate) use edom_protocol::sexp::{field, fields, int, number, string, tagged};

fn layout_sexp(layout: &SavedLayout) -> Sexp {
    match layout {
        SavedLayout::Window(window) => tagged(
            "window",
            [
                tagged("buffer", [int(window.buffer)]),
                tagged("point", [int(window.point)]),
                tagged("start", [int(window.start)]),
            ],
        ),
        SavedLayout::Split { axis, children } => {
            let axis = match axis {
                Axis::Columns => "columns",
                Axis::Rows => "rows",
            };
            tagged(
                "split",
                std::iter::once(Sexp::sym(axis)).chain(children.iter().map(|(share, child)| {
                    Sexp::list([Sexp::Int(i64::from(*share)), layout_sexp(child)])
                })),
            )
        }
    }
}

/// The one character of `text`, if it has exactly one.
/// The most characters a restored name keeps (R44).
const RESTORED_NAME_MAX: usize = 300;

/// The most frames a session brings back (R45).
pub const FRAMES_RESTORED_MAX: usize = 32;

/// A workspace's or buffer's name read from a session, cleaned as names made in the run are
/// (spec/core/session.md#R44, #R56): format characters dropped, control characters as
/// spaces, at most 300 characters.
fn restored_name(name: &str) -> String {
    name.chars()
        .filter(|c| !crate::unicode::hides_text(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(RESTORED_NAME_MAX)
        .collect()
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

fn layout_from(items: &[Sexp]) -> Option<SavedLayout> {
    match items {
        [head, rest @ ..] if head.as_sym() == Some("window") => {
            Some(SavedLayout::Window(SavedWindow {
                buffer: number(rest, "buffer"),
                point: number(rest, "point"),
                start: number(rest, "start"),
            }))
        }
        [head, axis, rest @ ..] if head.as_sym() == Some("split") => {
            let axis = match axis.as_sym() {
                Some("columns") => Axis::Columns,
                Some("rows") => Axis::Rows,
                _ => return None,
            };
            let children: Vec<(u32, SavedLayout)> = rest
                .iter()
                .filter_map(|child| match child.as_list() {
                    Some([share, layout]) => Some((
                        u32::try_from(share.as_int()?).ok()?,
                        layout_from(layout.as_list()?)?,
                    )),
                    _ => None,
                })
                .collect();
            Some(SavedLayout::Split { axis, children })
        }
        _ => None,
    }
}

/// Write `sexp` with line breaks: a list that does not fit on a line puts each of its
/// elements after the first on a line of its own.
fn pretty(sexp: &Sexp, indent: usize, out: &mut String) {
    const WIDTH: usize = 88;
    let flat = sexp.to_string();
    let items = match sexp {
        Sexp::List(items) if indent + flat.len() > WIDTH && items.len() > 1 => items,
        _ => {
            out.push_str(&flat);
            return;
        }
    };
    out.push('(');
    pretty(&items[0], indent + 1, out);
    for item in &items[1..] {
        out.push('\n');
        out.push_str(&" ".repeat(indent + 1));
        pretty(item, indent + 1, out);
    }
    out.push(')');
}

/// Why a session's text was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// Not a session: a syntax error, or not what a session looks like.
    Malformed(String),
    /// Written by a newer version of the format.
    NewerVersion(i64),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Malformed(why) => write!(f, "not a session: {why}"),
            SessionError::NewerVersion(version) => write!(
                f,
                "written by a newer version (format {version}, this build reads {SESSION_VERSION})"
            ),
        }
    }
}

impl SavedSession {
    /// The session as text: versioned s-expressions in the wire protocol's syntax.
    pub fn to_text(&self) -> String {
        let workspaces = self.workspaces.iter().map(|workspace| {
            let buffers = workspace.buffers.iter().map(|buffer| {
                let content = match &buffer.content {
                    SavedContent::File(path) => tagged("file", [Sexp::str(path.as_str())]),
                    SavedContent::Page(url) => tagged("page", [Sexp::str(url.as_str())]),
                    SavedContent::Text(text) => tagged("text", [Sexp::str(text.as_str())]),
                    SavedContent::TooLarge => tagged("too-large", []),
                    SavedContent::Terminal(dir) => tagged("terminal", [Sexp::str(dir.as_str())]),
                    SavedContent::Directory(dir) => tagged("directory", [Sexp::str(dir.as_str())]),
                    SavedContent::Unknown => tagged("unknown", []),
                };
                let profile = buffer
                    .profile
                    .as_ref()
                    .map(|profile| tagged("profile", [Sexp::str(profile.as_str())]));
                let ptyd = buffer
                    .ptyd
                    .as_ref()
                    .map(|id| tagged("ptyd", [Sexp::str(id.as_str())]));
                let host = buffer
                    .host
                    .as_ref()
                    .map(|host| tagged("host", [Sexp::str(host.as_str())]));
                let marks = (!buffer.marks.is_empty()).then(|| {
                    tagged(
                        "marks",
                        buffer.marks.iter().map(|(name, pos)| {
                            Sexp::list([Sexp::str(name.to_string().as_str()), int(*pos)])
                        }),
                    )
                });
                let modes = (!buffer.modes.is_empty()).then(|| buffer.modes.to_sexp());
                tagged(
                    "buffer",
                    [
                        tagged("name", [Sexp::str(buffer.name.as_str())]),
                        content,
                        tagged("point", [int(buffer.point)]),
                    ]
                    .into_iter()
                    .chain(profile)
                    .chain(ptyd)
                    .chain(host)
                    .chain(marks)
                    .chain(modes),
                )
            });
            let name = workspace
                .name
                .as_ref()
                .map(|name| tagged("name", [Sexp::str(name.as_str())]));
            tagged(
                "workspace",
                name.into_iter()
                    .chain(
                        workspace
                            .placeholder
                            .map(|i| tagged("placeholder", [int(i)])),
                    )
                    .chain([
                        tagged("buffers", buffers),
                        tagged("recent", workspace.recent.iter().map(|i| int(*i))),
                        tagged("selected", [int(workspace.selected)]),
                        tagged("windows", [layout_sexp(&workspace.windows)]),
                    ])
                    .chain((!workspace.guests.is_empty()).then(|| {
                        tagged(
                            "guests",
                            workspace
                                .guests
                                .iter()
                                .map(|(w, b)| Sexp::list([int(*w), int(*b)])),
                        )
                    })),
            )
        });
        let sexp = tagged(
            "edom-session",
            [
                tagged("version", [Sexp::Int(SESSION_VERSION)]),
                tagged("current", [int(self.current)]),
            ]
            .into_iter()
            .chain(workspaces)
            .chain(
                (!self.frames.is_empty())
                    .then(|| tagged("frames", self.frames.iter().map(SavedFrame::to_sexp))),
            )
            // Lists that are empty are left out, as a build that did not know them would.
            .chain(
                [
                    ("recent-files", &self.recent_files),
                    ("projects", &self.projects),
                    ("remote-hosts", &self.remote_hosts),
                ]
                .into_iter()
                .filter(|(_, paths)| !paths.is_empty())
                .map(|(tag, paths)| tagged(tag, paths.iter().map(|p| Sexp::str(p.as_str())))),
            )
            .chain(
                [
                    ("theme", &self.theme.chosen),
                    ("theme-light", &self.theme.light),
                    ("theme-dark", &self.theme.dark),
                ]
                .into_iter()
                .filter_map(|(tag, name)| Some(tagged(tag, [Sexp::str(name.as_deref()?)]))),
            )
            .chain(self.font.as_ref().map(SavedFont::to_sexp))
            .chain(
                self.input_method
                    .as_deref()
                    .map(|name| tagged("input-method", [Sexp::str(name)])),
            )
            .chain((!self.marks.is_empty()).then(|| {
                tagged(
                    "marks",
                    self.marks.iter().map(|mark| {
                        Sexp::list([
                            Sexp::str(mark.name.to_string().as_str()),
                            Sexp::str(mark.path.as_str()),
                            int(mark.line),
                            int(mark.col),
                        ])
                    }),
                )
            })),
        );
        let mut out = String::new();
        pretty(&sexp, 0, &mut out);
        out.push('\n');
        out
    }

    /// Read a session from text. Fields this build does not know are passed over, and
    /// fields it misses get defaults, so a file edited by hand or written by an older
    /// build still loads. A file of a newer format version is refused.
    pub fn from_text(text: &str) -> Result<SavedSession, SessionError> {
        let malformed = |why: &str| SessionError::Malformed(why.to_owned());
        let sexp = Sexp::parse(text).map_err(|e| SessionError::Malformed(e.to_string()))?;
        let items = match sexp.as_list() {
            Some([head, rest @ ..]) if head.as_sym() == Some("edom-session") => rest,
            _ => return Err(malformed("it does not start with (edom-session")),
        };
        let version = field(items, "version")
            .and_then(|rest| rest.first())
            .and_then(Sexp::as_int)
            .ok_or_else(|| malformed("it has no version"))?;
        if version > SESSION_VERSION {
            return Err(SessionError::NewerVersion(version));
        }
        let workspaces = fields(items, "workspace")
            .map(|items| {
                let buffers = field(items, "buffers").unwrap_or(&[]);
                let buffers: Vec<SavedBuffer> = fields(buffers, "buffer")
                    .map(|items| {
                        let content = if let Some(path) = string(items, "file") {
                            SavedContent::File(path.to_owned())
                        } else if let Some(url) = string(items, "page") {
                            SavedContent::Page(url.to_owned())
                        } else if let Some(text) = string(items, "text") {
                            SavedContent::Text(text.to_owned())
                        } else if field(items, "too-large").is_some() {
                            SavedContent::TooLarge
                        } else if let Some(dir) = string(items, "directory") {
                            SavedContent::Directory(dir.to_owned())
                        } else if let Some(dir) = string(items, "terminal") {
                            SavedContent::Terminal(dir.to_owned())
                        } else {
                            // A kind of buffer this build does not know keeps its place.
                            SavedContent::Unknown
                        };
                        SavedBuffer {
                            name: restored_name(string(items, "name").unwrap_or("")),
                            content,
                            point: number(items, "point"),
                            profile: string(items, "profile").map(str::to_owned),
                            ptyd: string(items, "ptyd").map(str::to_owned),
                            host: string(items, "host").map(str::to_owned),
                            marks: field(items, "marks")
                                .unwrap_or(&[])
                                .iter()
                                .filter_map(|item| match item.as_list()? {
                                    [name, pos] => Some((
                                        single_char(name.as_str()?)?,
                                        usize::try_from(pos.as_int()?).ok()?,
                                    )),
                                    _ => None,
                                })
                                .collect(),
                            modes: field(items, "modes")
                                .map(SavedModes::from_items)
                                .unwrap_or_default(),
                        }
                    })
                    .collect();
                let recent = field(items, "recent")
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|i| usize::try_from(i.as_int()?).ok())
                    .collect();
                let windows = field(items, "windows")
                    .and_then(|rest| rest.first())
                    .and_then(Sexp::as_list)
                    .and_then(layout_from)
                    .unwrap_or(SavedLayout::Window(SavedWindow {
                        buffer: 0,
                        point: 0,
                        start: 0,
                    }));
                SavedWorkspace {
                    name: string(items, "name").map(restored_name),
                    placeholder: field(items, "placeholder")
                        .and_then(|f| f.first()?.as_int())
                        .and_then(|n| usize::try_from(n).ok()),
                    buffers,
                    recent,
                    windows,
                    selected: number(items, "selected"),
                    guests: field(items, "guests")
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(|item| match item.as_list()? {
                            [w, b] => Some((
                                usize::try_from(w.as_int()?).ok()?,
                                usize::try_from(b.as_int()?).ok()?,
                            )),
                            _ => None,
                        })
                        .collect(),
                }
            })
            .collect();
        let strings = |key: &str| -> Vec<String> {
            field(items, key)
                .unwrap_or(&[])
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        };
        Ok(SavedSession {
            workspaces,
            current: number(items, "current"),
            frames: field(items, "frames")
                .map(|frames| {
                    fields(frames, "frame")
                        .map(SavedFrame::from_items)
                        .collect()
                })
                .unwrap_or_default(),
            recent_files: strings("recent-files"),
            projects: strings("projects"),
            remote_hosts: strings("remote-hosts"),
            theme: SavedTheme {
                chosen: string(items, "theme")
                    .filter(|name| *name != "auto")
                    .map(str::to_owned),
                light: string(items, "theme-light").map(str::to_owned),
                dark: string(items, "theme-dark").map(str::to_owned),
            },
            font: field(items, "font").and_then(SavedFont::from_items),
            input_method: string(items, "input-method").map(str::to_owned),
            marks: field(items, "marks")
                .unwrap_or(&[])
                .iter()
                .filter_map(|item| match item.as_list()? {
                    [name, path, line, col] => Some(SavedMark {
                        name: single_char(name.as_str()?)?,
                        path: path.as_str()?.to_owned(),
                        line: usize::try_from(line.as_int()?).ok()?,
                        col: usize::try_from(col.as_int()?).ok()?,
                    }),
                    _ => None,
                })
                .collect(),
        })
    }
}

// ----- the editor's side -----------------------------------------------------------------------

impl Editor {
    /// The frames as the session keeps them.
    fn saved_frames(&self) -> Vec<SavedFrame> {
        self.frames
            .list
            .iter()
            .filter_map(|f| {
                Some(SavedFrame {
                    workspace: self.workspace_index(f.workspace)?,
                    rect: f.screen,
                })
            })
            .collect()
    }

    /// Note a change to what a session holds. Edits and window changes are counted where
    /// they are counted anyway.
    pub(crate) fn note_session_change(&mut self) {
        self.session.changes += 1;
    }

    /// A number that changes when what [`Editor::session`] returns may have changed in a
    /// way worth saving: a workspace or buffer was made, removed, renamed or switched to, a
    /// window layout changed, or text was edited. Moving point and scrolling alone do not
    /// change it; they are in the session whenever it is taken. Reading it costs three
    /// additions, so a host can ask after every key.
    pub fn session_generation(&self) -> u64 {
        self.session
            .changes
            .wrapping_add(self.window_layout_revision())
            .wrapping_add(self.log.len() as u64)
    }

    /// Whether [`Editor::session_generation`] has changed since the session was last saved
    /// or loaded. True in an editor that has done neither.
    pub fn session_is_dirty(&self) -> bool {
        self.session.saved != Some(self.session_generation())
    }

    /// What of the editor survives a restart: the row of workspaces with their names, each
    /// workspace's buffers and their order, its windows with their shares, and every
    /// window's buffer, point and scroll position. A buffer is kept as its file's path, as
    /// its page's URL, or, when it has neither, as its text. The minibuffer, buffers that
    /// belong to no workspace, undo history and unsaved changes to files are not kept.
    pub fn session(&self) -> SavedSession {
        // Every workspace's kept buffers first: a guest is named by its owner's list.
        let kept: Vec<Vec<BufferId>> = self
            .workspaces
            .iter()
            .map(|workspace| {
                self.workspace_buffers(workspace.id)
                    .into_iter()
                    .filter(|id| self.saved_content(*id).is_some())
                    .collect()
            })
            .collect();
        let owner_of = |buffer: BufferId| -> Option<(usize, usize)> {
            kept.iter()
                .enumerate()
                .find_map(|(w, ids)| ids.iter().position(|id| *id == buffer).map(|b| (w, b)))
        };
        let workspaces = self
            .workspaces
            .iter()
            .enumerate()
            .map(|(w, workspace)| {
                let ids: Vec<BufferId> = kept[w].clone();
                let mut buffers: Vec<SavedBuffer> = ids
                    .iter()
                    .filter_map(|id| {
                        Some(SavedBuffer {
                            name: self.saved_name(*id)?,
                            content: self.saved_content(*id)?,
                            point: self.buffer(*id)?.point(),
                            profile: self.saved_profile(*id),
                            ptyd: self.terminal_saved_session(*id),
                            host: self.terminal_saved_host(*id),
                            marks: self.evil_buffer_marks(*id),
                            modes: self.saved_modes(*id),
                        })
                    })
                    .collect();
                if buffers.is_empty() {
                    buffers.push(SavedBuffer {
                        name: SCRATCH.to_owned(),
                        content: SavedContent::Text(String::new()),
                        point: 0,
                        profile: None,
                        ptyd: None,
                        host: None,
                        marks: Vec::new(),
                        modes: SavedModes::default(),
                    });
                }
                // What this run did not restore goes back as it was (FILES-0017), unless
                // a buffer visits its file now.
                buffers.extend(
                    self.session
                        .kept
                        .iter()
                        .filter(|(at, _)| *at == workspace.id)
                        .filter(|(_, kept)| match &kept.content {
                            SavedContent::File(path) => !self.visits_path(Path::new(path)),
                            _ => true,
                        })
                        .map(|(_, kept)| kept.clone()),
                );
                let guests: Vec<BufferId> = workspace
                    .guests
                    .iter()
                    .copied()
                    .filter(|g| owner_of(*g).is_some_and(|(own, _)| own != w))
                    .collect();
                let base = buffers.len();
                let index = |id: BufferId| {
                    ids.iter()
                        .position(|other| *other == id)
                        .or_else(|| guests.iter().position(|g| *g == id).map(|g| base + g))
                };
                let (windows, selected) = self.save_windows(w, &index);
                SavedWorkspace {
                    placeholder: self.untouched_placeholder(workspace).and_then(index),
                    name: workspace
                        .named
                        .then(|| self.workspace_name(workspace.id).unwrap_or("").to_owned()),
                    buffers,
                    recent: workspace
                        .recent
                        .iter()
                        .filter_map(|id| index(*id))
                        .collect(),
                    windows,
                    selected,
                    guests: guests.iter().filter_map(|g| owner_of(*g)).collect(),
                }
            })
            .collect();
        // A path that is not UTF-8 cannot be written down.
        let paths = |paths: &[std::path::PathBuf]| -> Vec<String> {
            paths
                .iter()
                .filter_map(|path| path.to_str().map(str::to_owned))
                .collect()
        };
        SavedSession {
            workspaces,
            current: self.workspace_index(self.workspace).unwrap_or(0),
            frames: self.saved_frames(),
            recent_files: paths(self.recent_files()),
            projects: paths(self.known_projects()),
            theme: self.saved_theme(),
            font: (*self.font() != FontSetting::default()).then(|| SavedFont::of(self.font())),
            marks: self.evil_saved_marks(),
            input_method: self.default_input_method().map(|m| m.name().to_owned()),
            remote_hosts: self.terminal_remote_history().to_vec(),
        }
    }

    /// `buffer`'s text modes where they differ from what it starts with.
    fn saved_modes(&self, buffer: BufferId) -> SavedModes {
        let prose = self.is_prose(buffer);
        let fill = self.fill.buffers.get(&buffer).copied().unwrap_or_default();
        let visual_line = self.visual_line_mode(buffer);
        let visual_fill = self.visual_fill_saved(buffer);
        SavedModes {
            visual_line: (visual_line != prose).then_some(visual_line),
            // auto-fill is on by default wherever the other prose modes are (decision 0045),
            // so a buffer it was turned off in is remembered as off.
            auto_fill: (fill.auto != prose).then_some(fill.auto),
            fill_column: self.own_fill_column(buffer),
            visual_fill: (visual_fill.on != prose).then_some(visual_fill.on),
            visual_fill_width: visual_fill.width,
            visual_fill_center: visual_fill.center,
            line_numbers: self.line_numbers_saved(buffer),
        }
    }

    /// Give a restored buffer the modes the session kept for it.
    fn restore_modes(&mut self, buffer: BufferId, modes: SavedModes) {
        if let Some(on) = modes.visual_line {
            let _ = self.set_visual_line_mode(buffer, on);
        }
        if let Some(on) = modes.auto_fill {
            self.set_auto_fill(buffer, on);
        }
        if modes.fill_column.is_some() {
            self.set_fill_column(buffer, modes.fill_column);
        }
        if let Some(on) = modes.visual_fill {
            let _ = self.set_visual_fill_column_mode(buffer, on);
        }
        if modes.visual_fill_width.is_some() {
            self.set_visual_fill_column_width(buffer, modes.visual_fill_width);
        }
        if modes.visual_fill_center.is_some() {
            self.set_visual_fill_column_center_text(buffer, modes.visual_fill_center);
        }
        if let Some(on) = modes.line_numbers {
            let _ = self.set_display_line_numbers_mode(buffer, on);
        }
    }

    /// The name `buffer` is kept under: a page still named by its URL loses the URL's query
    /// and fragment, as its URL does.
    fn saved_name(&self, buffer: BufferId) -> Option<String> {
        // A terminal by what it was started as: its program sets its title again.
        if let Some(base) = self.terminal_base(buffer) {
            return Some(base.to_owned());
        }
        let name = self.buffer_name(buffer)?;
        Some(match self.page(buffer) {
            Some(page) if name == page.url() => session_url(name),
            _ => name.to_owned(),
        })
    }

    /// What brings `buffer` back, or `None` for a buffer a session does not keep.
    fn saved_content(&self, buffer: BufferId) -> Option<SavedContent> {
        if self.is_terminal(buffer) {
            return self.terminal_saved_dir(buffer).map(SavedContent::Terminal);
        }
        if let Some(page) = self.page(buffer) {
            // A private page leaves nothing on disk, its address included (WV-0034); no
            // page's query or fragment is kept: magic links, OAuth codes and search terms live
            // there (P-10, F-07).
            // A reader made from a private page is of that profile too (browser-security R44).
            if self.web_profile(buffer) == crate::PRIVATE_PROFILE {
                return None;
            }
            // An extension's own page is the extension's, under an address made for this
            // install: it is not brought back (WV-0038).
            if self.web_extension_page(buffer).is_some() {
                return None;
            }
            return Some(SavedContent::Page(session_url(page.url())));
        }
        // A PDF is never written down as its text: a file of the owner's comes back by its
        // path, a page's download (private or not) not at all (spec/web/pdf.md#R107).
        if let Some(info) = self.pdf_info(buffer) {
            return match info.source {
                crate::pdf::PdfSource::File(path) => {
                    path.to_str().map(|p| SavedContent::File(p.to_owned()))
                }
                crate::pdf::PdfSource::Download { .. } => None,
            };
        }
        if let Some(dir) = self.directory_shown(buffer) {
            return dir.to_str().map(|d| SavedContent::Directory(d.to_owned()));
        }
        // A page's field edited in a buffer belongs to a page of this run (WV-0042).
        if self.is_field_edit(buffer) {
            return None;
        }
        // The undo tree's visualizer is drawn from a tree that is not kept.
        if self.is_undo_visualizer(buffer) {
            return None;
        }
        // A package's buffer that is read again from elsewhere (a version control view),
        // or that belongs to a command that has gone (a message being written).
        if self.packages_keep_in_session(buffer) == Some(false) {
            return None;
        }
        // A file remote control or the edit server opened, before the owner acted in it,
        // would come back as his at the next start (spec/platform/remote-control.md#R100).
        if self.remote_control_holds(buffer) {
            return None;
        }
        // A remote directory's listing is the host's, read again when wanted; the list of
        // connections is this run's.
        if self.remote.dirs.contains_key(&buffer)
            || self.buffer_name(buffer) == Some(crate::remote::REMOTE_CONNECTIONS_BUFFER)
        {
            return None;
        }
        if self.remote.visits.contains_key(&buffer) {
            // By its canonical name only (spec/platform/remote-files.md#R109).
            return self.remote_canonical(buffer).map(SavedContent::File);
        }
        if let Some(path) = self.buffer_file(buffer) {
            // A path that is not UTF-8 cannot be written down.
            return path.to_str().map(|p| SavedContent::File(p.to_owned()));
        }
        // A rendered form that came from neither a page nor a file cannot be rebuilt.
        if self.is_rendered(buffer) {
            return None;
        }
        let leaf = self.buffer(buffer)?;
        Some(if leaf.rope().len_bytes() > SESSION_TEXT_LIMIT {
            SavedContent::TooLarge
        } else {
            SavedContent::Text(leaf.text())
        })
    }

    /// Replace the editor's workspaces by those of `session`. Meant for startup: the
    /// workspaces there are go, with their buffers and undo histories, without asking.
    ///
    /// This never fails as a whole. A file that is gone, unreadable, too large or not UTF-8
    /// is left out; a window that showed it shows another buffer of its workspace; a
    /// workspace left with nothing gets an empty `*scratch*`. Each such case is one of the
    /// notes returned. Files are read here, on the caller's thread. Pages are not fetched
    /// here: a page buffer comes back empty, and the fetch starts on a background thread
    /// when a window of the current workspace first shows it. Nothing is restored, and one
    /// note says so, while a prompt is open or when the session has no workspace.
    pub fn restore_session(&mut self, session: &SavedSession) -> Vec<String> {
        // What it sets of the settings is the session's (decision 0053).
        self.while_restoring(|ed| ed.restore_session_now(session))
    }

    fn restore_session_now(&mut self, session: &SavedSession) -> Vec<String> {
        let mut notes = Vec::new();
        if self.minibuffer().is_some() {
            notes.push("A session is not restored while the minibuffer is active".to_owned());
            return notes;
        }
        if session.workspaces.is_empty() {
            notes.push("The session holds no workspace".to_owned());
            return notes;
        }
        let old = self.workspaces();
        // The buffers that are about to go no longer hold their files.
        let doomed: Vec<BufferId> = self
            .visits
            .keys()
            .copied()
            .filter(|id| self.buffer_workspace(*id).is_some())
            .collect();
        for id in doomed {
            self.visits.remove(&id);
            self.auto_revert_forget(id);
        }
        // The buffers of every workspace first, then the windows, which may show a buffer
        // of another workspace as a guest (WIN-0020).
        let restored: Vec<(NodeId, Vec<Option<BufferId>>)> = session
            .workspaces
            .iter()
            .map(|saved| self.restore_workspace_buffers(saved, &mut notes))
            .collect();
        let mut made: Vec<NodeId> = Vec::new();
        for (saved, (id, buffers)) in session.workspaces.iter().zip(&restored) {
            let guests: Vec<Option<BufferId>> = saved
                .guests
                .iter()
                .map(|(w, b)| {
                    restored
                        .get(*w)
                        .filter(|(other, _)| other != id)
                        .and_then(|(_, buffers)| buffers.get(*b).copied().flatten())
                })
                .collect();
            self.restore_workspace(*id, saved, buffers.clone(), &guests);
            made.push(*id);
        }
        let current = made[session.current.min(made.len() - 1)];
        let buffer = self
            .workspace_current_buffer(current)
            .expect("just restored");
        // The frames, the focused one first: it shows the current workspace (WIN-0018).
        // A session from before frames comes back in one.
        let mut shown: Vec<(NodeId, Option<ScreenRect>)> = vec![(current, None)];
        // The frame that showed the current workspace had the keyboard; if none did, the
        // first frame shows it.
        let focused = session
            .frames
            .iter()
            .position(|f| made.get(f.workspace) == Some(&current))
            .or((!session.frames.is_empty()).then_some(0));
        if let Some(focused) = focused {
            shown[0].1 = session.frames[focused].rect;
        }
        // At most FRAMES_RESTORED_MAX frames, the focused one among them (R45).
        let dropped = session.frames.len().saturating_sub(FRAMES_RESTORED_MAX);
        if dropped > 0 {
            notes.push(format!("{dropped} frames of the session were not restored"));
        }
        for (i, frame) in session.frames.iter().enumerate() {
            if Some(i) == focused {
                continue;
            }
            if shown.len() >= FRAMES_RESTORED_MAX {
                break;
            }
            // A workspace that is gone: the frame shows one no frame shows, or is dropped
            // when none is free (spec/core/windows.md#R69).
            let workspace = made.get(frame.workspace).copied().unwrap_or(0);
            shown.push((workspace, frame.rect));
        }
        self.restore_frames(&shown, &made);
        self.show(current, buffer);
        for id in old {
            // Cannot fail: these are workspaces, none is current, no prompt is open.
            let _ = self.remove_node(id);
        }
        // Names last: the workspaces that went may have had them.
        for (id, saved) in made.iter().zip(&session.workspaces) {
            if let Some(name) = &saved.name {
                if let Err(error) = self.rename_workspace(*id, name) {
                    notes.push(format!("Workspace {name} lost its name: {}", error.message));
                }
            }
        }
        self.load_shown_pages(current);
        notes.extend(self.terminal_note_detached());
        self.restore_theme(&session.theme);
        // An init file's font wins over the session's (decision 0035).
        if let Some(font) = session.font.as_ref().filter(|_| !self.fonts.init_chose) {
            self.set_font(font.setting());
        }
        self.set_remembered(
            session.recent_files.iter().map(Into::into).collect(),
            session.projects.iter().map(Into::into).collect(),
        );
        self.set_terminal_remote_history(session.remote_hosts.clone());
        self.evil_restore_marks(&session.marks);
        if let Some(method) = session
            .input_method
            .as_deref()
            .and_then(|name| self.input_method_named(name))
        {
            self.set_default_input_method(Some(method));
        }
        self.note_session_change();
        notes
    }

    /// Make the node of one workspace of a session at the end of the row, and its buffers
    /// (`None` for one that could not be restored).
    fn restore_workspace_buffers(
        &mut self,
        saved: &SavedWorkspace,
        notes: &mut Vec<String>,
    ) -> (NodeId, Vec<Option<BufferId>>) {
        let id = self
            .create_element(Tree::ROOT, "restored", "workspace")
            .expect("the root takes children");
        let buffers: Vec<Option<BufferId>> = saved
            .buffers
            .iter()
            .map(|buffer| {
                // A buffer always has a name. Sessions saved on 2026-11-15 could list the
                // text leaves inside a web page's mirror as nameless buffers; they are
                // passed over.
                if buffer.name.is_empty() && matches!(buffer.content, SavedContent::Text(_)) {
                    return None;
                }
                // One buffer that cannot be brought back, even by a bug, does not stop the
                // others; it stays in the session for the next run (FILES-0017).
                let restored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.restore_buffer(id, buffer, notes)
                }))
                .unwrap_or_else(|_| {
                    Err(NotRestored {
                        why: "an internal error (logged)".to_owned(),
                        keep: true,
                    })
                });
                match restored {
                    Ok(made) => Some(made),
                    Err(NotRestored { why, keep: true }) => {
                        notes.push(format!(
                            "{} was not restored: {why}; it stays in the session",
                            buffer.name
                        ));
                        self.session.kept.push((id, buffer.clone()));
                        None
                    }
                    Err(NotRestored { why, keep: false }) => {
                        notes.push(format!("{} was not restored: {why}", buffer.name));
                        None
                    }
                }
            })
            .collect();
        (id, buffers)
    }

    /// Bring back one buffer of a session in workspace `id`: its content, point, marks
    /// and modes. A buffer that cannot be brought back says why, and whether it stays in
    /// the session: it does unless what it showed is gone for good (a file deleted from a
    /// directory that is still there, a page whose address is not one).
    fn restore_buffer(
        &mut self,
        id: NodeId,
        buffer: &SavedBuffer,
        notes: &mut Vec<String>,
    ) -> Result<BufferId, NotRestored> {
        let lost = |why: String| NotRestored { why, keep: false };
        let kept = |why: String| NotRestored { why, keep: true };
        let made = match &buffer.content {
            // A remote file comes back unread: its host is reached when it is first shown
            // (spec/platform/remote-files.md#R107); a broken name is dropped.
            SavedContent::File(path) if crate::remote::FileName::looks_remote(path) => {
                match crate::remote::FileName::parse(path) {
                    Ok(crate::remote::FileName::Remote(name)) => self
                        .restore_remote_buffer(id, &name, buffer.point)
                        .map_err(|error| lost(error.message)),
                    _ => Err(lost(format!(
                        "{} was not restored: not a remote file name",
                        crate::unicode::shown_name(path, 200)
                    ))),
                }
            }
            SavedContent::File(path) => self
                .restore_file_buffer(id, Path::new(path))
                .map_err(|error| self.not_restored_path(Path::new(path), error.message)),
            SavedContent::Page(url) => self
                .restore_page_buffer(id, &buffer.name, url)
                .inspect(|page| {
                    if let Some(profile) = buffer.profile.as_deref() {
                        self.restore_web_profile(*page, profile);
                    }
                })
                .map_err(lost),
            SavedContent::Text(text) => self
                .create_text_node(id, &buffer.name, text)
                .map_err(|error| kept(error.message)),
            SavedContent::TooLarge => {
                notes.push(format!(
                    "The text of {} was too large to keep; it is empty",
                    buffer.name
                ));
                self.create_text_node(id, &buffer.name, "")
                    .map_err(|error| lost(error.message))
            }
            SavedContent::Terminal(dir) => self
                .restore_terminal_buffer(
                    id,
                    &buffer.name,
                    dir,
                    buffer.ptyd.as_deref(),
                    buffer.host.as_deref(),
                )
                .map_err(lost),
            SavedContent::Directory(dir) => self
                .directory_buffer_in(id, std::path::Path::new(dir))
                .map_err(|error| self.not_restored_path(Path::new(dir), error.message)),
            SavedContent::Unknown => Err(lost("a kind this build does not know".to_owned())),
        }?;
        if let Some(leaf) = self.tree.buffer_mut(made) {
            leaf.set_point(buffer.point.min(leaf.len_chars()));
        }
        for (name, pos) in &buffer.marks {
            if name.is_ascii_lowercase() {
                self.evil_set_local_mark(made, *name, *pos);
            }
        }
        self.restore_modes(made, buffer.modes);
        Ok(made)
    }

    /// Why a file or directory of a session was not restored, and whether it stays: not
    /// when it is gone from a directory that is still there; yes when its directory is
    /// missing too (a volume not mounted, a disk not attached), or it is there and could
    /// not be read.
    fn not_restored_path(&self, path: &Path, why: String) -> NotRestored {
        let path = self.absolute(path);
        let files = self.broker.files();
        let gone = files
            .metadata(&path)
            .is_err_and(|error| error.kind == FsErrorKind::NotFound);
        let parent_there = path.parent().is_some_and(|dir| files.metadata(dir).is_ok());
        let duplicate = why == "a buffer visits the file already";
        NotRestored {
            why,
            keep: !duplicate && !(gone && parent_there),
        }
    }

    /// Whether a buffer visits `path` now.
    fn visits_path(&self, path: &Path) -> bool {
        self.visits
            .keys()
            .any(|id| self.buffer_file(*id) == Some(path))
    }

    /// Finish workspace `id` of a session: its windows over its `buffers` and then its
    /// `guests` (WIN-0020), its buffer order, its files' undo histories.
    fn restore_workspace(
        &mut self,
        id: NodeId,
        saved: &SavedWorkspace,
        mut buffers: Vec<Option<BufferId>>,
        guests: &[Option<BufferId>],
    ) {
        let own = buffers.len();
        let placeholder = saved.placeholder.and_then(|i| {
            let b = saved.buffers.get(i)?;
            if b.name == SCRATCH
                && matches!(&b.content, SavedContent::Text(text) if text.is_empty())
            {
                buffers[i]
            } else {
                None
            }
        });
        let (fallback, placeholder) = match buffers.iter().flatten().next() {
            Some(first) => (*first, placeholder),
            None => {
                let scratch = self
                    .create_text_node(id, SCRATCH, "")
                    .expect("a workspace takes children");
                (scratch, Some(scratch))
            }
        };
        buffers.extend_from_slice(guests);
        let windows = self.restore_windows(&saved.windows, saved.selected, &buffers, fallback);
        let current = windows.selected_buffer();
        let mut recent: Vec<BufferId> = Vec::new();
        for buffer in std::iter::once(current).chain(
            saved
                .recent
                .iter()
                .filter_map(|i| buffers.get(*i).copied().flatten()),
        ) {
            if !recent.contains(&buffer) {
                recent.push(buffer);
            }
        }
        self.workspaces.push(Workspace {
            id,
            named: false,
            current,
            placeholder,
            recent,
            windows,
            guests: guests.iter().flatten().copied().collect(),
        });
        // The files' saved histories go into their buffers' own undo trees.
        for buffer in buffers[..own].iter().flatten() {
            if self.buffer_file(*buffer).is_some() {
                self.restore_undo_history(*buffer);
            }
        }
    }

    /// A page buffer for `url` in `workspace` that is fetched when it is first shown.
    fn restore_page_buffer(
        &mut self,
        workspace: NodeId,
        name: &str,
        url: &str,
    ) -> Result<BufferId, String> {
        let url = crate::Url::parse(url).map_err(|error| format!("{url} is not a URL: {error}"))?;
        let buffer = self
            .page_buffer_in(workspace, name, &url)
            .map_err(|error| error.message)?;
        self.session.lazy_pages.push(buffer);
        Ok(buffer)
    }

    /// Start fetching, in the background, the restored pages that windows of `workspace`
    /// show and that have not been fetched yet. Called when a workspace becomes current.
    pub(crate) fn load_shown_pages(&mut self, workspace: NodeId) {
        if self.session.lazy_pages.is_empty() {
            return;
        }
        let shown: Vec<BufferId> = self
            .workspace_windows(workspace)
            .into_iter()
            .filter_map(|window| self.window_buffer(window))
            .collect();
        let (wanted, later): (Vec<BufferId>, Vec<BufferId>) =
            std::mem::take(&mut self.session.lazy_pages)
                .into_iter()
                .filter(|buffer| self.buffer(*buffer).is_some())
                .partition(|buffer| shown.contains(buffer));
        self.session.lazy_pages = later;
        for buffer in wanted {
            self.load_restored_page(buffer);
        }
    }

    /// Whether a restored page buffer is still waiting to be shown before it is fetched.
    pub fn page_is_deferred(&self, buffer: BufferId) -> bool {
        self.session.lazy_pages.contains(&buffer)
    }

    /// Write the session to `path` through the editor's file access, atomically: a reader
    /// sees the old file or the new one. The directory is created if it is missing. What
    /// was there is kept as `path.bak.1` when a backup is due (FILES-0017), as the
    /// application's saver keeps it.
    pub fn save_session(&mut self, path: impl AsRef<Path>) -> Result<(), WireError> {
        let path = path.as_ref();
        let text = self.session().to_text();
        let failed = |error: crate::fs::FsError| WireError::new(FILE_ERROR, error.message);
        if let Some(dir) = path.parent() {
            if self.broker.files().metadata(dir).is_err() {
                // Only the owner's (R53).
                self.broker
                    .files()
                    .create_private_dir_all(dir)
                    .map_err(failed)?;
            }
        }
        // A link planted at the session's name is replaced, not written through (R39).
        let files = self.broker.files();
        // A file and backups written before R65 lose the user names and passwords of the
        // pages they keep before anything else is kept from them.
        scrub_kept_sessions(
            path,
            |file| files.read(file, crate::fs::SESSION_SCRUB_LIMIT).ok(),
            |file, bytes| {
                let _ = files.write_private_here(file, bytes);
            },
        );
        files.keep_backups(path, text.len() as u64);
        files
            .write_private_here(path, text.as_bytes())
            .map_err(failed)?;
        self.session.saved = Some(self.session_generation());
        Ok(())
    }

    /// Read the session at `path` and restore it ([`Editor::restore_session`]). This never
    /// fails: a file that is not there means a first start and nothing is said; a file that
    /// cannot be read or understood, or that a newer version wrote, leaves the editor as it
    /// is, with a note. The notes are also put in the echo area.
    pub fn load_session(&mut self, path: impl AsRef<Path>) -> SessionLoad {
        self.examine_session(path.as_ref(), true)
    }

    /// Look at the session at `path` as [`Editor::load_session`] does, without restoring
    /// it: for a run that does not restore its session (safe mode) but will save over the
    /// file. A file from a newer version says `newer_version` (never written over), one that
    /// cannot be read says `keep_file`, and one that cannot be understood is moved aside
    /// first (spec/shell/app.md#R100, spec/core/session.md R12, R14, R20).
    pub fn check_session_file(&mut self, path: impl AsRef<Path>) -> SessionLoad {
        self.examine_session(path.as_ref(), false)
    }

    fn examine_session(&mut self, path: &Path, restore: bool) -> SessionLoad {
        self.session.file = Some(path.to_owned());
        let shown = self.abbreviate_path(path);
        let mut load = SessionLoad::default();
        // A file that could not be read at all (a directory, no permission, too large) is
        // left where it is and not saved over; one that was read and not understood is
        // moved aside, and this run's session takes its name (FILES-0017).
        let mut unreadable = false;
        let text = match self.broker.files().read(path, SESSION_FILE_LIMIT) {
            Ok(bytes) => String::from_utf8(bytes).map_err(|_| "it is not UTF-8".to_owned()),
            Err(error) if error.kind == FsErrorKind::NotFound => return load,
            Err(error) => {
                unreadable = true;
                Err(error.message)
            }
        };
        let session = text.and_then(|text| match SavedSession::from_text(&text) {
            Ok(session) => Ok(session),
            Err(error) => {
                load.newer_version = matches!(error, SessionError::NewerVersion(_));
                Err(error.to_string())
            }
        });
        match session {
            Ok(_) if !restore => {}
            Ok(session) if !session.workspaces.is_empty() => {
                load.notes = self.restore_session(&session);
                load.restored = self.minibuffer().is_none();
                self.session.saved = Some(self.session_generation());
            }
            Ok(_) => load.notes.push(format!(
                "Session {shown} holds no workspace; starting fresh"
            )),
            Err(why) if unreadable => {
                load.keep_file = true;
                load.notes.push(format!(
                    "Session {shown} was not restored: {why}; this run's session is not saved"
                ));
            }
            // Never saved over (FILES-0017): moved aside, or else kept as it is.
            Err(why) if !load.newer_version => match self.broker.files().move_aside_broken(path) {
                Ok(aside) => {
                    load.notes.push(format!(
                        "Session {shown} was not restored: {why}; it was moved to {}",
                        self.abbreviate_path(&aside)
                    ));
                    load.moved_aside = Some(aside);
                }
                Err(error) => {
                    load.keep_file = true;
                    load.notes.push(format!(
                        "Session {shown} was not restored: {why}; it is kept as it is and \
                             this run's session is not saved ({})",
                        error.message
                    ));
                }
            },
            Err(why) => load
                .notes
                .push(format!("Session {shown} was not restored: {why}")),
        }
        if !load.notes.is_empty() {
            self.set_message(load.notes.join("; "));
        }
        load
    }
}

impl Editor {
    // ----- saving paused, safe mode (SHELL-0002, SHELL-0003) ------------------------------

    /// Pause automatic saving: of the session while idle and at quit, and of files' undo
    /// histories. The host calls this after it caught a panic, since what the editor holds
    /// may then be half changed (SHELL-0002); `resume-automatic-saving` goes on.
    pub fn pause_saving(&mut self, why: impl Into<String>) {
        if self.session.paused.is_none() {
            self.session.paused = Some(why.into());
        }
    }

    /// Why automatic saving is paused, if it is.
    pub fn saving_paused(&self) -> Option<&str> {
        self.session.paused.as_deref()
    }

    /// Go on saving automatically: what the editor holds now is what is saved.
    pub fn resume_saving(&mut self) {
        self.session.paused = None;
        if let Some(safe) = self.session.safe_mode.as_mut() {
            safe.restored = true;
        }
    }

    /// Start in safe mode, for `why` (SHELL-0003): the session is not restored, and it is
    /// not saved until it has been (`session-restore`) or the owner says to
    /// (`resume-automatic-saving`).
    pub fn set_safe_mode(&mut self, why: Option<String>) {
        self.session.safe_mode = why.map(|why| SafeMode {
            why,
            restored: false,
        });
    }

    /// Why this run is in safe mode, if it is.
    pub fn safe_mode(&self) -> Option<&str> {
        self.session
            .safe_mode
            .as_ref()
            .map(|safe| safe.why.as_str())
    }

    /// Whether the session may be saved over its file now: saving is not paused, and a
    /// run in safe mode has its session back.
    pub fn session_saving_allowed(&self) -> bool {
        self.session.paused.is_none()
            && self
                .session
                .safe_mode
                .as_ref()
                .is_none_or(|safe| safe.restored)
    }

    /// The session file of this run (set by [`Editor::load_session`], or by a host that
    /// did not load it).
    pub fn set_session_file(&mut self, file: Option<std::path::PathBuf>) {
        self.session.file = file;
    }

    pub fn session_file(&self) -> Option<&Path> {
        self.session.file.as_deref()
    }

    /// How many buffers of the session were not restored and are kept for the next save.
    pub fn session_kept_count(&self) -> usize {
        self.session.kept.len()
    }

    /// The names of the buffers without a file whose text is over [`SESSION_TEXT_LIMIT`]:
    /// a session keeps their names and not their text, so they come back empty.
    pub fn session_texts_too_large(&self) -> Vec<String> {
        self.workspaces
            .iter()
            .flat_map(|workspace| self.workspace_buffers(workspace.id))
            .filter(|id| self.saved_content(*id) == Some(SavedContent::TooLarge))
            .filter_map(|id| self.buffer_name(id).map(str::to_owned))
            .collect()
    }

    /// Restore workspace `index` of the session `session` beside the ones there are,
    /// and show it. Its guests are not brought back. The notes say what was not.
    pub fn restore_session_workspace(
        &mut self,
        session: &SavedSession,
        index: usize,
    ) -> Vec<String> {
        let mut notes = Vec::new();
        let Some(saved) = session.workspaces.get(index) else {
            notes.push(format!("The session has no workspace {}", index + 1));
            return notes;
        };
        if self.minibuffer().is_some() {
            notes.push("A workspace is not restored while the minibuffer is active".to_owned());
            return notes;
        }
        self.while_restoring(|ed| {
            let (id, buffers) = ed.restore_workspace_buffers(saved, &mut notes);
            ed.restore_workspace(id, saved, buffers, &[]);
            if let Some(name) = &saved.name {
                if let Err(error) = ed.rename_workspace(id, name) {
                    notes.push(format!("Workspace {name} lost its name: {}", error.message));
                }
            }
            if let Some(buffer) = ed.workspace_current_buffer(id) {
                ed.show(id, buffer);
            }
            ed.load_shown_pages(id);
            ed.note_session_change();
        });
        notes
    }

    /// Read the session file of this run.
    fn read_session_file(&self) -> Result<SavedSession, WireError> {
        let Some(path) = self.session.file.clone() else {
            return Err(WireError::new(FILE_ERROR, "This run has no session file"));
        };
        let bytes = self
            .broker
            .files()
            .read(&path, SESSION_FILE_LIMIT)
            .map_err(|error| WireError::new(FILE_ERROR, error.message))?;
        let text = String::from_utf8(bytes)
            .map_err(|_| WireError::new(FILE_ERROR, "The session file is not UTF-8"))?;
        SavedSession::from_text(&text)
            .map_err(|error| WireError::new(FILE_ERROR, error.to_string()))
    }
}

/// Restore the session from its file, replacing the workspaces there are; in safe mode,
/// saving then goes on.
fn restore_from_file(ed: &mut Editor) {
    let path = ed.session.file.clone().unwrap_or_default();
    let load = ed.load_session(&path);
    if load.restored {
        if let Some(safe) = ed.session.safe_mode.as_mut() {
            safe.restored = true;
        }
        if load.notes.is_empty() {
            ed.set_message("Session restored");
        }
    }
}

/// The session's commands: restoring it in safe mode, going on after an internal error.
pub(crate) fn install(ed: &mut Editor) {
    use crate::command::Command;
    use crate::here;
    use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
    use edom_protocol::Effect::{External, Local};

    ed.define_command(
        Command::new(
            "session-restore",
            External,
            "Restore the session saved by the last run, replacing the workspaces there are: \
             what a start does, and what one in safe mode leaves to the owner (SHELL-0003). \
             Asks first if a buffer has unsaved changes. Saving the session goes on once it \
             is back.",
            here!(),
        )
        .run(|ed, _| {
            // Said now if the file cannot be read, before anything is replaced.
            ed.read_session_file()?;
            if ed.unsaved_work_buffers().is_empty() {
                restore_from_file(ed);
                return Ok(());
            }
            ed.confirm(
                "Restoring the session replaces the workspaces open now, and buffers with \
                 unsaved changes; go on?",
                |ed| {
                    restore_from_file(ed);
                    Ok(AfterPrompt::Done)
                },
            )
        }),
    );
    ed.define_command(
        Command::new(
            "session-restore-workspace",
            External,
            "Restore one workspace of the session saved by the last run, chosen by its \
             place and name, beside the workspaces there are: in safe mode a session can be \
             brought back a workspace at a time, to find the one that fails (SHELL-0003). \
             The session is not saved until all of it is back (session-restore) or the \
             owner says so (resume-automatic-saving).",
            here!(),
        )
        .run(|ed, _| {
            let session = ed.read_session_file()?;
            let names: Vec<Candidate> = session
                .workspaces
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    let n = w.buffers.len();
                    Candidate::new(match &w.name {
                        Some(name) => format!("{} {name} ({n} buffers)", i + 1),
                        None => format!("{} ({n} buffers)", i + 1),
                    })
                })
                .collect();
            let prompt = Prompt::call("Restore workspace: ", move |ed, answer| {
                let index = answer
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1));
                let Some(index) = index else {
                    ed.set_message(format!("No workspace {answer}"));
                    return Ok(AfterPrompt::Done);
                };
                let notes = ed.restore_session_workspace(&session, index);
                if notes.is_empty() {
                    ed.set_message(format!("Workspace {} restored", index + 1));
                } else {
                    ed.set_message(notes.join("; "));
                }
                Ok(AfterPrompt::Done)
            });
            ed.prompt(prompt.candidates(names).require_match(true))
        }),
    );
    ed.define_command(
        Command::new(
            "session-forget-unrestored",
            Local,
            "Forget the buffers of the session that were not restored this run (a file on a \
             volume that is not mounted, a buffer whose restore failed): the next save no \
             longer keeps them (FILES-0017).",
            here!(),
        )
        .run(|ed, _| {
            let n = std::mem::take(&mut ed.session.kept).len();
            ed.note_session_change();
            ed.set_message(match n {
                0 => "No buffer of the session was left unrestored".to_owned(),
                1 => "1 unrestored buffer forgotten".to_owned(),
                n => format!("{n} unrestored buffers forgotten"),
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "resume-automatic-saving",
            External,
            "Go on saving the session and files' undo histories automatically, after an \
             internal error paused it (SHELL-0002), or in safe mode before the session was \
             restored (SHELL-0003): what edom holds now is what is saved. The file it \
             replaces is kept as session.sexp.bak.1 (FILES-0017).",
            here!(),
        )
        .run(|ed, _| {
            ed.resume_saving();
            ed.set_message("Saving automatically again");
            Ok(())
        }),
    );
    ed.define_mode_line_segment(crate::mode_line::ModeLineSegment::new(
        "safety",
        crate::mode_line::SegmentPlace::Left,
        -10,
        200,
        std::sync::Arc::new(|ed: &Editor, _| {
            let mut shown = Vec::new();
            if ed.safe_mode().is_some() {
                shown.push(
                    crate::mode_line::SegmentText::new("safe mode")
                        .face("mode-line-warning")
                        .command("session-restore"),
                );
            }
            if ed.saving_paused().is_some() {
                shown.push(
                    crate::mode_line::SegmentText::new("saving paused")
                        .face("mode-line-error")
                        .command("resume-automatic-saving"),
                );
            }
            shown
        }),
    ));
}

/// `url` as the session keeps it: without its query and fragment.
pub(crate) fn session_url(url: &str) -> String {
    match crate::Url::parse(url) {
        Ok(mut parsed) => {
            parsed.set_query(None);
            parsed.set_fragment(None);
            // Nor its user name and password, as the history keeps it (R65).
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.into()
        }
        Err(_) => {
            let bare = url.split(['?', '#']).next().unwrap_or_default();
            without_userinfo(bare).unwrap_or_else(|| bare.to_owned())
        }
    }
}

/// Take the user names and passwords of pages out of the session file at `path` and its
/// backups, as written before R65 kept them out (spec/core/session.md#R65): what is read
/// with `read` and has any is written back without them with `write`. Called before each
/// save, by the editor's saver and the application's.
pub fn scrub_kept_sessions(
    path: &Path,
    read: impl Fn(&Path) -> Option<Vec<u8>>,
    write: impl Fn(&Path, &[u8]),
) {
    let mut kept = vec![path.to_path_buf()];
    kept.extend((1..=crate::fs::BACKUPS).map(|n| crate::fs::backup_path(path, n)));
    for file in kept {
        let Some(bytes) = read(&file) else {
            continue;
        };
        if let Some(scrubbed) = std::str::from_utf8(&bytes).ok().and_then(without_userinfo) {
            write(&file, scrubbed.as_bytes());
        }
    }
}

/// `text` with the `user:password@` of every `scheme://user:password@host` in it taken
/// out, or `None` when it has none: what a session file written before R65 is scrubbed
/// with.
pub(crate) fn without_userinfo(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let end = after
            .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | ')' | '(') || c.is_whitespace())
            .unwrap_or(after.len());
        let authority = &after[..end];
        match authority.rfind('@') {
            Some(sign) => {
                changed = true;
                out.push_str(&authority[sign + 1..]);
            }
            None => out.push_str(authority),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    changed.then_some(out)
}
