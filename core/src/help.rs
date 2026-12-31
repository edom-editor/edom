//! The `*Help*` buffer and `list-settings` (decision 0055).
//!
//! `describe-key` (`C-h k`), `describe-function` (`C-h f`), `describe-variable` (`C-h v`) and
//! `describe-mode` (`C-h m`) write what they say into the read-only buffer [`HELP_BUFFER`],
//! shown in another window as Emacs shows `*Help*`: the window that already shows it, else
//! the least recently used other window, else a new one split off the selected one. The
//! window is selected only when the setting `help-window-select` says so (Emacs's option, nil
//! by default). In `*Help*`, `q` quits the window (deleting it when it was made for the
//! help) and `RET` follows the link at point: a source location opens the file at its line
//! in another window, a command or a variable is described, `list-settings` lists the
//! settings. `C-h c` (`describe-key-briefly`) stays a line in the echo area.
//!
//! `list-settings` is the customize view: every setting, the core's first and then by
//! package, with its value and the first line of its docstring, in [`SETTINGS_BUFFER`].
//! `RET` on one reads a new value (with the choices offered for a choice or a boolean) and
//! sets it for this session, as a command; `w` (or `Y` in evil's normal state) puts the
//! `(setopt NAME VALUE)` form on the kill ring, so the owner's files stay hand-written; `g`
//! (`g r`) lists again. It never writes a file.

use std::path::PathBuf;

use edom_protocol::{BufferId, Effect, KeySeq, Sexp, Value, WireError};

use crate::command::{Command, Invocation};
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::focus::NODE_PRECEDENCE;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::package::{show, SettingKind, SettingScope, SettingSpec};
use crate::settings::shown;
use crate::window::WindowId;

/// The buffer the `describe-` commands write to.
pub const HELP_BUFFER: &str = "*Help*";
/// The layer of `*Help*` and `*Settings*`, in every input state.
pub const HELP_MODE_LAYER: &str = "help-mode";
/// Its layer in evil's normal state.
pub const HELP_MODE_NORMAL_LAYER: &str = "help-mode/normal";
/// Its layer when evil is off.
pub const HELP_MODE_EMACS_LAYER: &str = "help-mode/emacs";
/// The buffer `list-settings` shows.
pub const SETTINGS_BUFFER: &str = "*Settings*";
/// The layer of `*Settings*`, in every input state.
pub const SETTINGS_LAYER: &str = "settings-list";
/// Its layer in evil's normal state.
pub const SETTINGS_NORMAL_LAYER: &str = "settings-list/normal";
/// Its layer when evil is off.
pub const SETTINGS_EMACS_LAYER: &str = "settings-list/emacs";

/// Where a link of `*Help*` leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelpLink {
    /// A file and a line, `file:line`: relative to edom's sources, or absolute.
    Source(String),
    Command(String),
    Variable(String),
    ListSettings,
}

/// A page of help being written: its text and the links in it, as character ranges.
#[derive(Debug, Default, Clone)]
pub struct HelpText {
    text: String,
    chars: usize,
    links: Vec<(usize, usize, HelpLink)>,
}

impl HelpText {
    pub fn new() -> HelpText {
        HelpText::default()
    }

    /// Add `text`.
    pub fn push(&mut self, text: &str) -> &mut HelpText {
        self.text.push_str(text);
        self.chars += text.chars().count();
        self
    }

    /// Add `text` as a link to `to`.
    pub fn link(&mut self, text: &str, to: HelpLink) -> &mut HelpText {
        let start = self.chars;
        self.push(text);
        self.links.push((start, self.chars, to));
        self
    }

    /// Add `text` and a newline.
    pub fn line(&mut self, text: &str) -> &mut HelpText {
        self.push(text).push("\n")
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Add `other` after a rule: the next facet of a name `describe-symbol` describes
    /// (decision 0098), as Emacs separates a function's documentation from a variable's.
    pub fn append_section(&mut self, other: HelpText) -> &mut HelpText {
        if !self.text.is_empty() {
            if !self.text.ends_with('\n') {
                self.push("\n");
            }
            self.push("\n").line(&"─".repeat(SECTION_RULE)).push("\n");
        }
        let start = self.chars;
        self.push(&other.text);
        self.links.extend(
            other
                .links
                .into_iter()
                .map(|(from, to, link)| (from + start, to + start, link)),
        );
        self
    }
}

/// How long the rule between two facets of one name is, in characters.
const SECTION_RULE: usize = 60;

/// The help and settings views, held by the editor.
#[derive(Default)]
pub(crate) struct HelpState {
    buffer: Option<BufferId>,
    links: Vec<(usize, usize, HelpLink)>,
    /// The window made to show help, which `q` deletes.
    pub(crate) window: Option<WindowId>,
    settings: Option<BufferId>,
    /// The setting each line of `*Settings*` stands for.
    settings_lines: Vec<Option<String>>,
}

/// A source location's file, as a path to open: absolute, or relative to edom's sources
/// ([`source_root`]).
fn source_path(file: &str) -> PathBuf {
    let path = PathBuf::from(file);
    if path.is_absolute() {
        return path;
    }
    match source_root() {
        Some(root) => root.join(path),
        None => path,
    }
}

/// Where edom's sources are: `$EDOM_ROOT`; else, in a development build, the checkout it
/// was built from; else the application bundle's `Contents/Resources` when edom runs from
/// one, or the nearest directory above the executable that holds `lisp/runtime` (a
/// checkout's `target/`). A release build names no directory of the machine it was built
/// on (`just app` remaps them, SEC-0176), so it finds its sources where it runs.
fn source_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("EDOM_ROOT").filter(|r| !r.is_empty()) {
        return Some(PathBuf::from(root));
    }
    #[cfg(debug_assertions)]
    if let Some(root) = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        return Some(root.to_owned());
    }
    let exe = std::env::current_exe().ok()?;
    if let Some(checkout) = exe
        .ancestors()
        .find(|dir| dir.join("lisp").join("runtime").is_dir())
    {
        return Some(checkout.to_path_buf());
    }
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    (macos.ends_with("MacOS") && contents.ends_with("Contents")).then(|| contents.join("Resources"))
}

/// "file:line" as its parts.
fn split_source(at: &str) -> (&str, Option<usize>) {
    match at.rsplit_once(':') {
        Some((file, line)) => match line.parse() {
            Ok(line) => (file, Some(line)),
            Err(_) => (at, None),
        },
        None => (at, None),
    }
}

/// A value as `setopt` takes it in Lisp: a list quoted.
fn lisp_form(value: &Value) -> String {
    match value {
        Value::List(items) if !items.is_empty() => format!("'{}", show(value)),
        Value::List(_) => "'()".to_owned(),
        _ => show(value),
    }
}

/// The text a value is edited as: as Lisp writes it, a string with its quotes.
fn edit_text(value: &Value) -> String {
    match value {
        Value::List(items) if items.is_empty() => String::new(),
        _ => show(value),
    }
}

/// What was typed for a setting, as a value: Lisp's syntax (`72`, `"JuliaMono"`, `#t`,
/// `(180 20)`, a symbol as its name), or the text itself when it does not read.
fn read_value(text: &str) -> Value {
    let text = text.trim().trim_start_matches('\'');
    if text.is_empty() {
        return Value::nil();
    }
    fn value(sexp: &Sexp) -> Value {
        match sexp {
            Sexp::Int(n) => Value::Int(*n),
            Sexp::Str(s) | Sexp::Sym(s) => Value::Str(s.clone()),
            Sexp::Bool(b) => Value::Bool(*b),
            Sexp::List(items) => Value::List(items.iter().map(value).collect()),
        }
    }
    match Sexp::parse(text) {
        Ok(sexp) => value(&sexp),
        Err(_) => Value::Str(text.to_owned()),
    }
}

impl Editor {
    // ----- *Help* ----------------------------------------------------------------------------

    /// Show `page` in `*Help*`, in another window (see the module's documentation).
    pub fn show_help(&mut self, page: HelpText) -> Result<(), WireError> {
        let buffer = self.help_buffer()?;
        self.replace_buffer_text(buffer, &page.text, 0);
        self.help.links = page.links;
        self.display_view(buffer)
    }

    /// The text `*Help*` shows, if there is one.
    pub fn help_text(&self) -> Option<String> {
        self.help
            .buffer
            .and_then(|b| self.buffer(b))
            .map(|b| b.text())
    }

    /// The text `*Settings*` shows, if there is one.
    pub fn settings_list_text(&self) -> Option<String> {
        self.help
            .settings
            .and_then(|b| self.buffer(b))
            .map(|b| b.text())
    }

    fn help_buffer(&mut self) -> Result<BufferId, WireError> {
        if let Some(id) = self.help.buffer.filter(|b| self.buffer(*b).is_some()) {
            return Ok(id);
        }
        let id = self.create_text_node(self.current_workspace(), HELP_BUFFER, "")?;
        self.set_buffer_read_only(id, true)?;
        self.give_major_mode(id, crate::major_mode::HELP_MODE);
        self.help.buffer = Some(id);
        Ok(id)
    }

    /// Show `buffer` in a window other than the selected one, as Emacs's `display-buffer`
    /// does for help: one that shows it already, the least recently used other window, or a
    /// new one; selected when `help-window-select` is on, or when it is the selected
    /// window's already.
    fn display_view(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let selected = self.selected_window();
        let window = match self
            .workspace_windows(self.current_workspace())
            .into_iter()
            .find(|w| self.window_buffer(*w) == Some(buffer))
        {
            Some(window) => window,
            None => {
                let (window, new) = self.other_window_for_display()?;
                if new {
                    self.help.window = Some(window);
                }
                self.set_window_buffer(window, buffer)?;
                window
            }
        };
        if window != selected {
            self.set_window_point(window, 0)?;
            let _ = self.set_window_start(window, 0);
        } else {
            self.set_point(buffer, 0)?;
        }
        if self.setting_bool("help-window-select") && window != selected {
            self.select_window(window)?;
        }
        Ok(())
    }

    /// Whether `buffer` is the help buffer or the settings list, whose layers apply in it.
    pub(crate) fn is_help_view(&self, base: &str, buffer: BufferId) -> bool {
        match base {
            HELP_MODE_LAYER => {
                self.help.buffer == Some(buffer) || self.help.settings == Some(buffer)
            }
            SETTINGS_LAYER => self.help.settings == Some(buffer),
            _ => false,
        }
    }

    /// The link at `pos` of `*Help*`.
    pub fn help_link_at(&self, buffer: BufferId, pos: usize) -> Option<HelpLink> {
        if self.help.buffer != Some(buffer) {
            return None;
        }
        self.help
            .links
            .iter()
            .find(|(start, end, _)| (*start..*end).contains(&pos))
            .map(|(_, _, to)| to.clone())
    }

    /// Move point `by` links on in `*Help*` (back when negative), wrapping around, as
    /// Emacs's `forward-button` does.
    fn help_move_to_link(&mut self, buffer: BufferId, by: i64) -> Result<(), WireError> {
        if self.help.buffer != Some(buffer) {
            return Err(WireError::new(BAD_INPUT, "Not in *Help*"));
        }
        let mut starts: Vec<usize> = self.help.links.iter().map(|(s, _, _)| *s).collect();
        starts.sort_unstable();
        starts.dedup();
        if starts.is_empty() {
            return Err(WireError::new(BAD_INPUT, "No buttons"));
        }
        let mut pos = self.buf(buffer)?.point();
        for _ in 0..by.unsigned_abs() {
            pos = match by > 0 {
                true => starts.iter().find(|s| **s > pos).unwrap_or(&starts[0]),
                false => starts
                    .iter()
                    .rev()
                    .find(|s| **s < pos)
                    .unwrap_or(&starts[starts.len() - 1]),
            }
            .to_owned();
        }
        self.set_point(buffer, pos)
    }

    fn follow_help_link(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let pos = self.buf(buffer)?.point();
        // Point on the line of a link and not on it: the line's only link.
        let link = self.help_link_at(buffer, pos).or_else(|| {
            let buf = self.buffer(buffer)?;
            let line = buf.line_of(pos);
            let (start, end) = (buf.line_start(line), buf.line_start(line + 1));
            let mut on_line = self
                .help
                .links
                .iter()
                .filter(|(s, _, _)| (start..end.max(start + 1)).contains(s));
            match (on_line.next(), on_line.next()) {
                (Some((_, _, to)), None) => Some(to.clone()),
                _ => None,
            }
        });
        match link {
            Some(HelpLink::Source(at)) => self.visit_source(&at),
            Some(HelpLink::Command(name)) => {
                describe_command_named(self, &name);
                Ok(())
            }
            Some(HelpLink::Variable(name)) => {
                run_nested(self, "describe-variable", vec![Value::Str(name)])
            }
            Some(HelpLink::ListSettings) => self.list_settings(),
            None => Err(WireError::new(BAD_INPUT, "No link here")),
        }
    }

    /// Open `file:line` in another window, at its line.
    fn visit_source(&mut self, at: &str) -> Result<(), WireError> {
        let (file, line) = split_source(at);
        let path = source_path(file);
        if !path.exists() {
            return Err(WireError::new(
                BAD_INPUT,
                format!(
                    "{} is not here (edom's sources are not installed)",
                    path.display()
                ),
            ));
        }
        let (window, _) = self.other_window_for_display()?;
        self.select_window(window)?;
        let buffer = self.open_file(&path)?;
        if let (Some(line), Some(buf)) = (line, self.buffer(buffer)) {
            let pos = buf.line_start(line.saturating_sub(1).min(buf.len_lines() - 1));
            self.set_point(buffer, pos)?;
        }
        Ok(())
    }

    // ----- the pages -------------------------------------------------------------------------

    /// What `describe-key` shows for `keys`, or `None` when they run nothing.
    pub(crate) fn describe_key_page(&self, keys: &KeySeq) -> Option<HelpText> {
        let description = self.describe_key(keys)?;
        let mut page = HelpText::new();
        page.line(&self.describe_message(keys)).push("\n");
        page.push("Command: ")
            .link(
                &description.command,
                HelpLink::Command(description.command.clone()),
            )
            .push("\n");
        // `[remap ...]` (decision 0100): the key is bound to another command.
        if let Some((from, by)) = &description.remapped_from {
            page.push("Remapped from: ")
                .link(from, HelpLink::Command(from.clone()))
                .push(&format!(" (in {})\n", self.layer_display_name(by)));
        }
        if let Some(spec) = &description.spec {
            page.push("Effect: ").line(&spec.effect.to_string());
            page.push("Source: ")
                .link(
                    &spec.source.to_string(),
                    HelpLink::Source(spec.source.to_string()),
                )
                .push("\n");
            if let Some(package) = &description.package {
                page.push("Package: ").line(package);
            }
        }
        Some(page)
    }

    /// What `describe-function` shows for command `name`, or `None` when there is no such
    /// command.
    pub fn describe_command_page(&self, name: &str) -> Option<HelpText> {
        let spec = self.command(name)?.clone();
        let mut page = HelpText::new();
        page.line(&command_summary(self, name)?).push("\n");
        page.push("Effect: ").line(&spec.effect.to_string());
        page.push("Source: ")
            .link(
                &spec.source.to_string(),
                HelpLink::Source(spec.source.to_string()),
            )
            .push("\n");
        if let Some(package) = self.command_package(name) {
            page.push("Package: ").line(package);
        }
        let keys = self.where_is(name);
        if !keys.is_empty() {
            page.push("Keys:");
            for (layer, key) in keys {
                page.push(&format!(" {key} ({})", self.layer_display_name(&layer)));
            }
            page.push("\n");
        }
        // Where it is remapped to another command, in the current buffer (decision 0100).
        if let Some((to, by)) = self.command_remapping(name, self.current_buffer()) {
            page.push("Remapped to: ")
                .link(&to, HelpLink::Command(to.clone()))
                .push(&format!(" here (in {})\n", self.layer_display_name(&by)));
        }
        // Its advice (decisions 0060, 0185), outermost first: each piece's adder and
        // source.
        let advice = self.advice_lines(name);
        if !advice.is_empty() {
            page.line("Advice:");
            for line in advice {
                page.push("  ").line(&line);
            }
        }
        Some(page)
    }

    /// What `describe-function` shows for function `name` of the export registry (decision
    /// 0184): who defined it and where, how it answers, who may call it, what it replaced
    /// and its documentation. `None` when there is no such function.
    pub fn describe_function_page(&self, name: &str) -> Option<HelpText> {
        let info = self.function_info(name)?;
        let spec = &info.spec;
        let mut page = HelpText::new();
        let by = match &info.owner {
            crate::function::FunctionOwner::Lisp(package) => crate::command::defined_where(
                &crate::command::CommandSpec {
                    name: spec.name.clone(),
                    effect: spec.effect,
                    doc: String::new(),
                    source: spec.source.clone(),
                },
                Some(package),
            ),
            owner => format!("defined at {} by {}", spec.source, owner.label()),
        };
        page.line(&format!(
            "{name} is a function of the registry (effect: {}), {by}.",
            spec.effect
        ))
        .push("\n");
        page.push("Source: ")
            .link(
                &spec.source.to_string(),
                HelpLink::Source(spec.source.to_string()),
            )
            .push("\n");
        page.push("Answers: ").line(match info.native {
            true => "at once, in the core",
            false => "later, in its Lisp runtime",
        });
        page.push("Callers: ").line(match spec.callers {
            crate::function::Callers::Any => {
                "any; another principal than its package needs a function grant"
            }
            crate::function::Callers::Owner => "the owner's code only",
        });
        if let Some(replaced) = &info.replaced {
            page.push("Replaced: ")
                .line(&format!("the definition of {}", replaced.label()));
        }
        // Its advice (decision 0185), outermost first: each piece's adder and source.
        let advice = self.advice_lines(name);
        if !advice.is_empty() {
            page.line("Advice:");
            for line in advice {
                page.push("  ").line(&line);
            }
        }
        if !spec.doc.is_empty() {
            page.push("\n").line(&spec.doc);
        }
        Some(page)
    }

    /// What `describe-variable` shows for hook `name` (an event, decision 0056): what it is
    /// for, what its functions are called with, and what runs on it now. `None` when it is
    /// no hook.
    pub fn describe_hook_page(&self, name: &str) -> Option<HelpText> {
        let info = self.event(name)?;
        let mut page = HelpText::new();
        page.line(&format!("{name} is a hook of edom.")).push(
            "
",
        );
        page.push("Its functions are called with: ")
            .line(&match info.args {
                [] => "nothing".to_owned(),
                args => args.join(", "),
            });
        let functions = self.hook_functions(name);
        page.push("Value: ").line(&match functions.is_empty() {
            true => "nothing runs on it".to_owned(),
            false => functions.join("; "),
        });
        page.push(
            "
",
        );
        page.push(info.doc);
        page.push(
            "
",
        );
        page.line(&match info.lisp {
            true => format!("Add a function with (add-hook '{name} f); remove-hook takes it away."),
            false => "Only native packages hear it: it comes too often for Lisp.".to_owned(),
        });
        Some(page)
    }

    /// What `describe-variable` shows for setting `name` (the core's, a package's or one
    /// the Lisp defined), or `None` when it is no setting.
    pub fn describe_setting_page(&self, name: &str) -> Option<HelpText> {
        let (package, key) = self.split_setting_name(name);
        let spec = self.package_setting_spec(package, key)?;
        let value = self
            .package_setting(package, key)
            .unwrap_or_else(Value::nil);
        let definer = self.setting_definer(name);
        // A setting a Lisp package defined is the core's by name and the package's by
        // its definer.
        let owner = definer
            .as_ref()
            .and_then(|d| d.package.as_deref())
            .unwrap_or(package);
        let kind = match (&definer, owner) {
            (Some(_), p) if definer.as_ref().is_some_and(|d| d.elisp) => {
                format!("an option of the Elisp package {p}")
            }
            (Some(_), "") => "a setting defined in Lisp".to_owned(),
            (Some(_), p) => format!("a setting of the Lisp package {p}"),
            (None, "") => "a setting of edom".to_owned(),
            (None, p) => format!("a setting of the package {p}"),
        };
        let mut page = HelpText::new();
        page.line(&format!("{name} is {kind}.")).push("\n");
        page.push("Type: ")
            .line(&format!("{} ({})", spec.kind.type_name(), spec.kind_name()));
        page.push("Value: ").line(&shown(&value));
        page.push("Default: ").line(&shown(&spec.default));
        if spec.scope == SettingScope::Buffer {
            let buffer = self.help_subject_buffer();
            let local = (self.settings.core.contains_key(name)
                && self.setting_is_local(name, buffer))
            .then(|| self.setting_in(name, buffer))
            .flatten();
            page.push("In this buffer: ").line(&match local {
                Some(v) => shown(&v),
                None => "the global value (setq-local gives it its own)".to_owned(),
            });
        }
        page.push("Set by: ")
            .line(&match self.setting_origin(package, key) {
                Some(origin) => origin.to_string(),
                None => "nothing: it has its default".to_owned(),
            });
        page.push("Defined ");
        match definer.as_ref().and_then(|d| d.at.clone()) {
            Some(at) => {
                page.push("at ")
                    .link(&at, HelpLink::Source(at.clone()))
                    .push("\n");
            }
            None if package.is_empty() => {
                page.line("by edom");
            }
            None => {
                page.line(&format!("by the package {package}"));
            }
        }
        page.push("\n");
        page.line(if spec.doc.is_empty() {
            "Not documented."
        } else {
            spec.doc
        });
        page.push("\n");
        page.line(&format!("Set it with (setopt {name} ...)."));
        page.link("list-settings", HelpLink::ListSettings)
            .line(" lists every setting.");
        Some(page)
    }

    /// The buffer help speaks of: the selected one, or, when that is a help view, the one
    /// the other window shows.
    fn help_subject_buffer(&self) -> BufferId {
        let current = self.current_buffer();
        if self.help.buffer != Some(current) && self.help.settings != Some(current) {
            return current;
        }
        self.window_previous_buffer().unwrap_or(current)
    }

    /// What `describe-mode` shows for `buffer`.
    pub fn describe_mode_page(&self, buffer: BufferId) -> HelpText {
        let mode = self.buffer_mode_name(buffer);
        // The layers lookup consults here now, as Emacs's describe-mode lists the keymaps
        // active: those enabled in the buffer for the current input state, and the
        // context layers the nodes from the focus to the root bring.
        let focus = self.focus_in(buffer);
        let layers: Vec<String> = self
            .layers()
            .into_iter()
            .filter(|layer| {
                let active = self.layer_is_active(&layer.name, buffer);
                self.layer_rank(buffer, focus, &layer.name, active)
                    .is_some()
            })
            .map(|layer| layer.name)
            .collect();
        let mut page = HelpText::new();
        let shown: Vec<String> = layers.iter().map(|l| self.layer_display_name(l)).collect();
        page.line(&format!(
            "{mode} mode. Keys from the keymaps {}. C-h k describes a key.",
            shown.join("; ")
        ))
        .push("\n");
        // The major mode and what it derives from (decision 0061), each a link.
        let chain = self.major_mode_chain(buffer);
        if let Some((major, parents)) = chain.split_first() {
            page.push("Major mode ")
                .link(major, HelpLink::Command((*major).to_owned()));
            if !parents.is_empty() {
                page.push(", derived from ");
                for (i, parent) in parents.iter().enumerate() {
                    if i > 0 {
                        page.push(if i + 1 == parents.len() {
                            " and "
                        } else {
                            ", "
                        });
                    }
                    page.link(parent, HelpLink::Command((*parent).to_owned()));
                }
            }
            page.push(".\n\n");
        }
        // The minor modes on here (decision 0057), each a link to its command.
        let modes = self.modes_on(buffer);
        if !modes.is_empty() {
            page.line("Minor modes on here:");
            for m in &modes {
                page.push("  ")
                    .link(m.name, HelpLink::Command(m.name.to_owned()));
                if let Some(lighter) = m.lighter {
                    page.push(&format!(" ({})", lighter.trim()));
                }
                let first = m.doc.split(". ").next().unwrap_or("").trim_end_matches('.');
                page.push(&format!(": {first}.\n"));
            }
            page.push("\n");
        }
        for layer in &layers {
            if layer == GLOBAL_LAYER {
                continue;
            }
            let Ok(bindings) = self.layer_bindings(layer) else {
                continue;
            };
            if bindings.is_empty() {
                continue;
            }
            page.line(&format!("{}:", self.layer_display_name(layer)));
            for (key, command) in bindings {
                page.push(&format!("  {key:<16} "))
                    .link(&command, HelpLink::Command(command.clone()))
                    .push("\n");
            }
            page.push("\n");
        }
        page
    }

    // ----- list-settings ---------------------------------------------------------------------

    /// Every setting the registry knows, core first, then by package: (name, spec, value).
    fn all_settings(&self) -> Vec<(String, Option<String>, SettingSpec, Value)> {
        let mut rows: Vec<(String, Option<String>, SettingSpec, Value)> = Vec::new();
        for info in self.settings() {
            let package = info.definer.as_ref().and_then(|d| d.package.clone());
            rows.push((info.spec.name.to_owned(), package, info.spec, info.value));
        }
        for p in self.packages() {
            if p.kind != crate::package::PackageKind::Native {
                continue;
            }
            for (key, value) in p.settings {
                if let Some(spec) = self.package_setting_spec(&p.name, &key) {
                    rows.push((
                        crate::package::full_setting_name(&p.name, &key),
                        Some(p.name.clone()),
                        spec,
                        value,
                    ));
                }
            }
        }
        rows.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        rows
    }

    /// Show `*Settings*`, listed again.
    pub fn list_settings(&mut self) -> Result<(), WireError> {
        let buffer = match self.help.settings.filter(|b| self.buffer(*b).is_some()) {
            Some(id) => id,
            None => {
                let id = self.create_text_node(self.current_workspace(), SETTINGS_BUFFER, "")?;
                self.set_buffer_read_only(id, true)?;
                self.give_major_mode(id, "Custom-mode");
                self.help.settings = Some(id);
                id
            }
        };
        self.fill_settings_list(buffer);
        if self.current_buffer() == buffer {
            return Ok(());
        }
        self.switch_to_buffer(buffer)
    }

    fn fill_settings_list(&mut self, buffer: BufferId) {
        let point = self.buffer(buffer).map_or(0, |b| b.point());
        let rows = self.all_settings();
        let width = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
        let mut text = String::from(
            "Settings: RET sets one for this session, w copies its (setopt ...) form, g lists \
             again. Nothing here is written to a file. Anywhere: M-x customize-set-variable.\n",
        );
        let mut lines = vec![None];
        let mut group: Option<Option<String>> = None;
        for (name, package, spec, value) in rows {
            if group.as_ref() != Some(&package) {
                text.push('\n');
                lines.push(None);
                text.push_str(&match &package {
                    None => "edom\n".to_owned(),
                    Some(p) => format!("{p}\n"),
                });
                lines.push(None);
                group = Some(package);
            }
            let doc = spec.doc.lines().next().unwrap_or("");
            text.push_str(&format!("  {name:<width$} = {}    {doc}\n", shown(&value)));
            lines.push(Some(name));
        }
        let point = point.min(text.chars().count());
        self.replace_buffer_text(buffer, &text, point);
        self.help.settings_lines = lines;
    }

    /// The setting of the line at point of `*Settings*`.
    fn setting_at_point(&self, buffer: BufferId) -> Result<String, WireError> {
        if self.help.settings != Some(buffer) {
            return Err(WireError::new(
                BAD_INPUT,
                "Not in *Settings* (list-settings)",
            ));
        }
        let buf = self.buf(buffer)?;
        let line = buf.line_of(buf.point());
        self.help
            .settings_lines
            .get(line)
            .cloned()
            .flatten()
            .ok_or_else(|| WireError::new(BAD_INPUT, "No setting on this line"))
    }

    fn settings_list_edit(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let name = self.setting_at_point(buffer)?;
        self.edit_setting(name)
    }

    /// The spec of setting `name` (a core setting, or `PACKAGE-KEY`) and where it is kept:
    /// (package, key, spec).
    fn setting_named(&self, name: &str) -> Result<(String, String, SettingSpec), WireError> {
        let (package, key) = self.split_setting_name(name);
        let (package, key) = (package.to_owned(), key.to_owned());
        let spec = self
            .package_setting_spec(&package, &key)
            .ok_or_else(|| WireError::new(BAD_INPUT, format!("No setting {name}")))?;
        Ok((package, key, spec))
    }

    /// Set setting `name` to `value` for this session, as a command, and say so.
    fn set_setting_for_session(&mut self, name: &str, value: Value) -> Result<(), WireError> {
        let (package, key, _) = self.setting_named(name)?;
        self.package_set_at(&package, &key, value, None)?;
        let now = self
            .package_setting(&package, &key)
            .unwrap_or_else(Value::nil);
        self.set_message(format!("{name} is {} for this session", shown(&now)));
        if let Some(list) = self.help.settings {
            self.fill_settings_list(list);
        }
        Ok(())
    }

    /// Every setting's name, for a prompt: the settings *Settings* lists, each annotated
    /// with its value and the first line of what it is for.
    fn setting_name_candidates(&self) -> Vec<Candidate> {
        self.all_settings()
            .into_iter()
            .map(|(name, _, spec, value)| {
                let doc = spec.doc.lines().next().unwrap_or("");
                Candidate::annotated(name, format!("= {}    {doc}", shown(&value)))
            })
            .collect()
    }

    /// Read a setting's name with completion, then run `command` with it.
    fn read_setting_name(&mut self, prompt: &str, command: &'static str) -> Result<(), WireError> {
        let candidates = self.setting_name_candidates();
        self.prompt(
            Prompt::call(prompt, move |_, text| {
                Ok(AfterPrompt::Run {
                    command: command.to_owned(),
                    prefix_arg: None,
                    args: vec![Value::Str(text.trim().to_owned())],
                })
            })
            .candidates(candidates)
            .category(crate::minibuffer::Category::Variables)
            .history("customize-variable")
            .require_match(true),
        )
    }

    /// `customize-set-variable`: with a name and a value, set it; with a name, read the
    /// value; with nothing, read the name first.
    fn customize_set_variable(&mut self, args: &[Value]) -> Result<(), WireError> {
        match args {
            [] => self.read_setting_name("Set setting: ", "customize-set-variable"),
            [Value::Str(name)] => self.edit_setting(name.clone()),
            [Value::Str(name), value] => self.set_setting_for_session(name, value.clone()),
            _ => Err(WireError::new(
                BAD_INPUT,
                "customize-set-variable takes a setting's name and, optionally, a value",
            )),
        }
    }

    /// `customize-variable`: show *Settings* with point on setting `name`'s line, or read
    /// the name first.
    fn customize_variable(&mut self, args: &[Value]) -> Result<(), WireError> {
        let name = match args {
            [] => return self.read_setting_name("Customize setting: ", "customize-variable"),
            [Value::Str(name)] => name.clone(),
            _ => {
                return Err(WireError::new(
                    BAD_INPUT,
                    "customize-variable takes a setting's name",
                ))
            }
        };
        self.setting_named(&name)?;
        self.list_settings()?;
        let list = self.help.settings.expect("list-settings made *Settings*");
        let line = self
            .help
            .settings_lines
            .iter()
            .position(|l| l.as_deref() == Some(name.as_str()));
        if let (Some(line), Some(buf)) = (line, self.buffer(list)) {
            let at = buf.line_start(line);
            self.set_point(list, at)?;
        }
        Ok(())
    }

    /// Read a new value for setting `name`, checked against its type, and set it for this
    /// session: the choices for a boolean or a choice, else its value now to edit.
    fn edit_setting(&mut self, name: String) -> Result<(), WireError> {
        let (package, key, spec) = self.setting_named(&name)?;
        let value = self
            .package_setting(&package, &key)
            .unwrap_or_else(Value::nil);
        let choices: Vec<Candidate> = match spec.kind {
            SettingKind::Bool => vec![Candidate::new("#t"), Candidate::new("#f")],
            SettingKind::Choice(names) => names.iter().map(|n| Candidate::new(*n)).collect(),
            _ => Vec::new(),
        };
        let prompt = Prompt::call(
            format!("Set {name} ({}): ", spec.kind.type_name()),
            move |ed, text| {
                ed.set_setting_for_session(&name, read_value(text))?;
                Ok(AfterPrompt::Done)
            },
        );
        let prompt = if choices.is_empty() {
            prompt.initial_input(edit_text(&value))
        } else {
            prompt.candidates(choices)
        };
        self.prompt(prompt)
    }

    fn settings_list_copy(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let name = self.setting_at_point(buffer)?;
        let value = self.setting::<Value>(&name).unwrap_or_else(Value::nil);
        let form = format!("(setopt {name} {})", lisp_form(&value));
        self.set_message(format!("Copied {form}"));
        self.kill_new(form);
        Ok(())
    }
}

/// The paragraph that says what command `name` is.
fn command_summary(ed: &Editor, name: &str) -> Option<String> {
    let spec = ed.command(name)?;
    let kind = match ed.command_kind(name) {
        Some(crate::command::HandlerKind::Remote) => "Lisp",
        _ => "native",
    };
    let keys = match ed.bindings_text(name) {
        Some(keys) => format!("bound to {keys}"),
        None => "not bound to a key".to_owned(),
    };
    let mut message = format!(
        "{name} is a {kind} command (effect: {}), {}, {keys}.",
        spec.effect,
        crate::command::defined_where(spec, ed.command_package(name))
    );
    if !spec.doc.is_empty() {
        message.push(' ');
        message.push_str(&spec.doc);
    }
    Some(message)
}

/// Describe command `name` in `*Help*`; a name that is no command is said in the echo area.
pub(crate) fn describe_command_named(ed: &mut Editor, name: &str) {
    let Some(page) = ed.describe_command_page(name) else {
        ed.set_message(format!("{name} is not defined"));
        return;
    };
    let first = page.text().lines().next().unwrap_or("").to_owned();
    if ed.show_help(page).is_err() {
        ed.set_message(first);
    }
}

fn run_nested(ed: &mut Editor, name: &str, args: Vec<Value>) -> Result<(), WireError> {
    match ed.run_command_with_args(name, None, args) {
        crate::editor::KeyOutcome::Failed { error, .. } => Err(error),
        _ => Ok(()),
    }
}

/// A Lisp variable's page (`describe-lisp-variable`): its name, file, line, package, value
/// as Lisp prints it and docstring, as the Lisp half of describe-variable passes them.
fn describe_lisp_variable(ed: &mut Editor, args: &[Value]) -> Result<(), WireError> {
    let page = lisp_variable_page(args)?;
    ed.show_help(page)
}

/// [`describe_lisp_variable`]'s page.
fn lisp_variable_page(args: &[Value]) -> Result<HelpText, WireError> {
    let text = |i: usize| match args.get(i) {
        Some(Value::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let (Some(name), Some(file)) = (text(0), text(1)) else {
        return Err(WireError::new(
            BAD_INPUT,
            "describe-lisp-variable takes the name, file, line, package, value and docstring",
        ));
    };
    let line = match args.get(2) {
        Some(Value::Int(n)) => *n,
        _ => 1,
    };
    let at = format!("{file}:{line}");
    let mut page = HelpText::new();
    page.line(&format!("{name} is a variable of the control Lisp."))
        .push("\n");
    page.push("Value: ").line(&text(4).unwrap_or_default());
    page.push("Defined at ")
        .link(&at, HelpLink::Source(at.clone()))
        .push("\n");
    if let Some(package) = text(3) {
        page.push("Package: ").line(&package);
    }
    page.push("\n");
    page.line(&text(5).unwrap_or_else(|| "Not documented.".to_owned()));
    Ok(page)
}

/// `describe-lisp-function NAME FILE LINE PACKAGE ARGLIST DOC`: a function of the control
/// Lisp in `*Help*`, with its advice (decision 0079).
fn describe_lisp_function(ed: &mut Editor, args: &[Value]) -> Result<(), WireError> {
    let page = lisp_function_page(ed, args)?;
    ed.show_help(page)
}

/// [`describe_lisp_function`]'s page.
fn lisp_function_page(ed: &Editor, args: &[Value]) -> Result<HelpText, WireError> {
    let text = |i: usize| match args.get(i) {
        Some(Value::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let (Some(name), Some(file)) = (text(0), text(1)) else {
        return Err(WireError::new(
            BAD_INPUT,
            "describe-lisp-function takes the name, file, line, package, argument list and \
             docstring",
        ));
    };
    let line = match args.get(2) {
        Some(Value::Int(n)) => *n,
        _ => 1,
    };
    let at = format!("{file}:{line}");
    let mut page = HelpText::new();
    page.line(&format!("{name} is a function of the control Lisp."))
        .push("\n");
    page.line(&format!(
        "({name}{})",
        text(4).map(|a| format!(" {a}")).unwrap_or_default()
    ))
    .push("\n");
    page.push("Defined at ")
        .link(&at, HelpLink::Source(at.clone()))
        .push("\n");
    if let Some(package) = text(3) {
        page.push("Package: ").line(&package);
    }
    let advice = ed.advice_lines(&name);
    if !advice.is_empty() {
        page.line("Advice, outermost first:");
        for line in advice {
            page.line(&format!("  {line}"));
        }
    }
    page.push("\n");
    page.line(&text(5).unwrap_or_else(|| "Not documented.".to_owned()));
    Ok(page)
}

/// Everything `describe-symbol` knows of `name` (decision 0098), as Emacs's shows every
/// facet of a symbol: first what it is as a function (a command, or a function of the
/// control Lisp, whose facts the Lisp half passes as `function`), then what it is as a
/// variable (a setting, a hook, a variable of the control Lisp, passed as `variable`), each
/// after a rule. `None` when it is none of these.
fn symbol_page(
    ed: &Editor,
    name: &str,
    function: Option<&[Value]>,
    variable: Option<&[Value]>,
) -> Result<Option<HelpText>, WireError> {
    let with_name = |facts: &[Value]| {
        let mut args = vec![Value::Str(name.to_owned())];
        args.extend(facts.iter().cloned());
        args
    };
    let mut pages = Vec::new();
    match ed.describe_command_page(name) {
        Some(page) => pages.push(page),
        None => {
            if let Some(facts) = function {
                pages.push(lisp_function_page(ed, &with_name(facts))?);
            }
        }
    }
    pages.extend(ed.describe_setting_page(name));
    pages.extend(ed.describe_hook_page(name));
    if let Some(facts) = variable {
        pages.push(lisp_variable_page(&with_name(facts))?);
    }
    let mut pages = pages.into_iter();
    let Some(mut page) = pages.next() else {
        return Ok(None);
    };
    for more in pages {
        page.append_section(more);
    }
    Ok(Some(page))
}

/// `describe-lisp-symbol NAME FUNCTION VARIABLE`: describe-symbol's page, with the facts of
/// the control Lisp's function and variable of that name (each a list, or `()`) the Lisp half
/// passes.
fn describe_lisp_symbol(ed: &mut Editor, args: &[Value]) -> Result<(), WireError> {
    let Some(Value::Str(name)) = args.first() else {
        return Err(WireError::new(
            BAD_INPUT,
            "describe-lisp-symbol takes the name and the facts of its function and variable",
        ));
    };
    let facts = |i: usize| match args.get(i) {
        Some(Value::List(facts)) if !facts.is_empty() => Some(facts.as_slice()),
        _ => None,
    };
    match symbol_page(ed, name, facts(1), facts(2))? {
        Some(page) => ed.show_help(page),
        None => {
            ed.set_message(format!(
                "{name} is not a command, function, setting, hook or variable"
            ));
            Ok(())
        }
    }
}

/// The Lisp half of `describe-function` and `describe-symbol` (`lisp/init/eval.rkt`): it knows
/// the control Lisp's functions and variables. Its arguments: `"function"` or `"symbol"`, a
/// name or `#f`, and without a name the core's candidates.
pub const CONTROL_DESCRIBE_SYMBOL: &str = "control-describe-symbol";

/// `describe-function` and `describe-symbol` (decision 0079): a command is described here;
/// for `describe-symbol`, a setting or a hook too; anything else, and reading a name, is the
/// Lisp's, which knows its functions and variables. Without the Lisp, a name is read from
/// the commands.
fn describe_symbol(ed: &mut Editor, inv: &Invocation, what: &str) -> Result<(), WireError> {
    let lisp = ed.command_kind(CONTROL_DESCRIBE_SYMBOL) == Some(crate::HandlerKind::Remote);
    match inv.args.first() {
        Some(Value::Str(name)) => {
            if what == "symbol" {
                // Every facet of the name (decision 0098): the Lisp knows its functions and
                // variables and passes them back to describe-lisp-symbol.
                if lisp {
                    ed.then_run_lisp(
                        CONTROL_DESCRIBE_SYMBOL,
                        vec![Value::Str(what.to_owned()), Value::Str(name.clone())],
                    );
                    return Ok(());
                }
                if let Some(page) = symbol_page(ed, name, None, None)? {
                    return ed.show_help(page);
                }
            }
            if ed.command(name).is_some() {
                describe_command_named(ed, name);
                return Ok(());
            }
            // A function of the registry (decision 0184).
            if let Some(page) = ed.describe_function_page(name) {
                return ed.show_help(page);
            }
            if !lisp {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{name} is not a command, and the Lisp that knows its functions is not running"),
                ));
            }
            ed.then_run_lisp(
                CONTROL_DESCRIBE_SYMBOL,
                vec![Value::Str(what.to_owned()), Value::Str(name.clone())],
            );
            Ok(())
        }
        _ if !lisp => ed.prompt_for_command(
            &format!("Describe {what}: "),
            "describe-command",
            |ed, name| {
                describe_command_named(ed, name);
                Ok(AfterPrompt::Done)
            },
        ),
        _ => {
            let mut candidates: Vec<Value> = ed
                .commands()
                .into_iter()
                .map(|spec| {
                    Value::List(vec![
                        Value::Str(spec.name.clone()),
                        Value::Str(format!("command, {}", spec.effect)),
                    ])
                })
                .collect();
            if what == "symbol" {
                if let Value::List(more) = crate::settings::setting_candidates(ed) {
                    candidates.extend(more);
                }
            }
            ed.then_run_lisp(
                CONTROL_DESCRIBE_SYMBOL,
                vec![
                    Value::Str(what.to_owned()),
                    Value::Bool(false),
                    Value::List(candidates),
                ],
            );
            Ok(())
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Pure};
    ed.define_command(
        Command::new(
            "describe-function",
            Local,
            "Read the name of a function in the minibuffer, a command (native or Lisp) or a \
             function of the control Lisp, and show in *Help* what it is, where it is defined, \
             its keys or arguments, its advice and its documentation (Emacs's describe-function). \
             Given a name as an argument, does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-h f")])
        .run(|ed, inv| describe_symbol(ed, inv, "function")),
    );
    ed.define_command(
        Command::new(
            "describe-symbol",
            Local,
            "Read a name in the minibuffer and describe it in *Help*: as describe-function \
             does a command or a function, else as describe-variable does a setting, a hook or \
             a variable of the control Lisp (Emacs's describe-symbol). Given a name as an \
             argument, does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-h o")])
        .run(|ed, inv| describe_symbol(ed, inv, "symbol")),
    );
    ed.define_command(
        Command::new(
            "describe-lisp-function",
            Local,
            "Show a function of the control Lisp in *Help*: describe-function's Lisp half runs \
             it with the name, file, line, package, argument list and docstring.",
            here!(),
        )
        .run(|ed, inv| describe_lisp_function(ed, &inv.args)),
    );
    for layer in [
        HELP_MODE_LAYER,
        HELP_MODE_NORMAL_LAYER,
        HELP_MODE_EMACS_LAYER,
        SETTINGS_LAYER,
        SETTINGS_NORMAL_LAYER,
        SETTINGS_EMACS_LAYER,
    ] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    // Emacs's names of the keymaps (decision 0125).
    ed.alias_layer("help-mode-map", HELP_MODE_LAYER);
    ed.alias_layer("Custom-mode-map", SETTINGS_LAYER);
    ed.define_core_setting(
        crate::settings::spec(
            "help-window-select",
            SettingKind::Bool,
            Value::Bool(false),
            "Whether the window *Help* is shown in is selected, so that q quits it at once \
             (Emacs's help-window-select). Off: the selected window stays selected.",
        ),
        None,
    );
    ed.define_command(
        Command::new(
            "help-follow",
            Local,
            "In *Help*, follow the link at point (or the line's only link): a source location \
             opens the file at its line in another window, a command or a variable is described, \
             list-settings lists the settings.",
            here!(),
        )
        .keys(&[
            (HELP_MODE_NORMAL_LAYER, "RET"),
            (HELP_MODE_EMACS_LAYER, "RET"),
        ])
        .run(|ed, inv| ed.follow_help_link(inv.buffer)),
    );
    for (name, forward, doc) in [
        (
            "forward-button",
            true,
            "In *Help*, move point to the start of the next link, from the last to the first \
             (Emacs's forward-button). With a prefix argument, that many links on.",
        ),
        (
            "backward-button",
            false,
            "In *Help*, move point to the start of the link before, from the first to the last \
             (Emacs's backward-button). With a prefix argument, that many links back.",
        ),
    ] {
        let keys: &[(&str, &str)] = match forward {
            true => &[
                (HELP_MODE_NORMAL_LAYER, "TAB"),
                (HELP_MODE_EMACS_LAYER, "TAB"),
            ],
            false => &[
                (HELP_MODE_NORMAL_LAYER, "S-TAB"),
                (HELP_MODE_EMACS_LAYER, "S-TAB"),
            ],
        };
        ed.define_command(Command::new(name, Local, doc, here!()).keys(keys).run(
            move |ed, inv| {
                let n = inv.prefix_arg.unwrap_or(1);
                ed.help_move_to_link(inv.buffer, if forward { n } else { -n })
            },
        ));
    }
    for (layer, key) in [(HELP_MODE_NORMAL_LAYER, "q"), (HELP_MODE_EMACS_LAYER, "q")] {
        ed.bind_key_str(layer, key, "quit-window")
            .expect("valid binding");
    }
    ed.define_command(
        Command::new(
            "describe-key-briefly",
            Pure,
            "Read a key sequence and say in the echo area which command it runs, in one line. \
             C-h k says more, in *Help*.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-h c")])
        .run(|ed, _| {
            ed.describing = true;
            ed.describing_briefly = true;
            ed.set_message("Describe key briefly:");
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "describe-lisp-symbol",
            Local,
            "Show in *Help* everything a name is, as describe-symbol does: describe-symbol's \
             Lisp half runs it with the name and what it knows of the control Lisp's function \
             and variable of that name.",
            here!(),
        )
        .run(|ed, inv| describe_lisp_symbol(ed, &inv.args)),
    );
    ed.define_command(
        Command::new(
            "describe-lisp-variable",
            Local,
            "Show a variable of the control Lisp in *Help*: describe-variable's Lisp half runs \
             it with the name, file, line, package, value and docstring.",
            here!(),
        )
        .run(|ed, inv| describe_lisp_variable(ed, &inv.args)),
    );
    ed.define_command(
        Command::new(
            "list-settings",
            Local,
            "Show *Settings*: every setting, edom's first and then by package, with its value \
             and what it is for. RET on one sets it for this session (as M-x would); w copies its \
             (setopt NAME VALUE) form to the kill ring, for the init files, which nothing here \
             writes.",
            here!(),
        )
        .run(|ed, _| ed.list_settings()),
    );
    ed.define_command(
        Command::new(
            "customize",
            Local,
            "Show *Settings*, every setting with its value (Emacs's customize; the same as \
             list-settings).",
            here!(),
        )
        .run(|ed, _| ed.list_settings()),
    );
    for (name, doc) in [
        (
            "customize-set-variable",
            "Set a setting for this session: read its name, with completion over every \
             setting and its value, then its new value (the choices of a boolean or a choice, \
             else the value now to edit), checked against its type, as Emacs's \
             customize-set-variable. Nothing is written to a file; w in *Settings* copies the \
             (setopt NAME VALUE) form for the init files. Arguments: the name, and the value.",
        ),
        (
            "set-variable",
            "Set a setting for this session, as customize-set-variable does (Emacs's \
             set-variable). Arguments: the name, and the value.",
        ),
    ] {
        ed.define_command(
            Command::new(name, Local, doc, here!())
                .run(|ed, inv| ed.customize_set_variable(&inv.args)),
        );
    }
    for (name, doc) in [
        (
            "customize-variable",
            "Read a setting's name, with completion, and show *Settings* at its line, where \
             RET sets it (Emacs's customize-variable). Argument: the name.",
        ),
        (
            "customize-option",
            "Show *Settings* at a setting's line, as customize-variable does (Emacs's \
             customize-option). Argument: the name.",
        ),
    ] {
        ed.define_command(
            Command::new(name, Local, doc, here!()).run(|ed, inv| ed.customize_variable(&inv.args)),
        );
    }
    ed.define_command(
        Command::new(
            "settings-list-set",
            Local,
            "In *Settings*, read a new value for the setting on this line, checked against its \
             type, and set it for this session.",
            here!(),
        )
        .keys(&[
            (SETTINGS_NORMAL_LAYER, "RET"),
            (SETTINGS_EMACS_LAYER, "RET"),
        ])
        .run(|ed, inv| ed.settings_list_edit(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "settings-list-copy-setopt",
            Local,
            "In *Settings*, put the (setopt NAME VALUE) form of the setting on this line, with \
             its value now, on the kill ring.",
            here!(),
        )
        .keys(&[
            (SETTINGS_NORMAL_LAYER, "Y"),
            (SETTINGS_NORMAL_LAYER, "w"),
            (SETTINGS_EMACS_LAYER, "w"),
        ])
        .run(|ed, inv| ed.settings_list_copy(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "settings-list-refresh",
            Local,
            "In *Settings*, list the settings again with their values now.",
            here!(),
        )
        .keys(&[(SETTINGS_NORMAL_LAYER, "g r"), (SETTINGS_EMACS_LAYER, "g")])
        .run(|ed, inv| {
            if ed.help.settings != Some(inv.buffer) {
                return Err(WireError::new(
                    BAD_INPUT,
                    "Not in *Settings* (list-settings)",
                ));
            }
            ed.fill_settings_list(inv.buffer);
            Ok(())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_typed_for_a_setting() {
        assert_eq!(read_value("72"), Value::Int(72));
        assert_eq!(read_value("\"JuliaMono\""), Value::Str("JuliaMono".into()));
        assert_eq!(read_value("'ember"), Value::Str("ember".into()));
        assert_eq!(read_value("#t"), Value::Bool(true));
        assert_eq!(
            read_value("'(180 20)"),
            Value::List(vec![Value::Int(180), Value::Int(20)])
        );
        assert_eq!(read_value(""), Value::nil());
        assert_eq!(read_value("40%"), Value::Str("40%".into()));
        assert_eq!(lisp_form(&Value::List(vec![Value::Int(1)])), "'(1)");
        assert_eq!(split_source("a/b.rkt:12"), ("a/b.rkt", Some(12)));
    }
}
