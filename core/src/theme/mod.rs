//! Which theme the window is drawn in (decisions 0019 and 0033).
//!
//! A theme is data ([`ThemeSpec`], read from a small s-expression file): twelve are built
//! in (`builtin/*.theme`), and the owner's own are read from a directory the front end
//! names (`~/Library/Application Support/edom/themes/` in the app). The core holds the
//! choice: a theme by name, or `auto`, which follows the system's appearance with the
//! light and the dark theme used last. The engine draws [`Editor::theme`], and the front
//! end gives its window (and so its web views, which follow the window) the theme's
//! appearance.
//!
//! `load-theme` reads a name with live preview (moving through the candidates shows each;
//! `RET` keeps it, `C-g` puts the old one back); `theme-next`, `theme-previous` and
//! `theme-random` go through the cycle ([`Editor::theme_cycle`], settable). The session
//! keeps the choice and the light and dark themes last used.

mod spec;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use edom_protocol::{BufferId, Value, WireError};

pub use spec::{
    blend, contrast, dim_on, is_dark, luminance, parse_color, FaceStyle, Palette, ThemeError,
    ThemeSpec, Underline, COLOR_NAMES, DARK_TERMINAL, FACES, LIGHT_TERMINAL,
};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};

/// Light or dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

impl Appearance {
    pub fn name(self) -> &'static str {
        match self {
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }
}

/// The appearance the window is given: light, dark, or the system's (`auto`). What the
/// front end needs of the theme chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemeChoice {
    Light,
    Dark,
    /// Follow the system's appearance (System Settings, Appearance).
    #[default]
    Auto,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::Auto];

    pub fn name(self) -> &'static str {
        match self {
            ThemeChoice::Light => "light",
            ThemeChoice::Dark => "dark",
            ThemeChoice::Auto => "auto",
        }
    }

    /// The choice named `name` (`light`, `dark`, `auto`), ignoring case and surrounding
    /// white space.
    pub fn parse(name: &str) -> Option<ThemeChoice> {
        let name = name.trim();
        ThemeChoice::ALL
            .into_iter()
            .find(|choice| choice.name().eq_ignore_ascii_case(name))
    }
}

/// The built-in themes' files, by name.
const BUILTIN_FILES: [(&str, &str); 17] = [
    ("edom-light", include_str!("builtin/edom-light.theme")),
    ("edom-dark", include_str!("builtin/edom-dark.theme")),
    ("ember", include_str!("builtin/ember.theme")),
    ("abyss", include_str!("builtin/abyss.theme")),
    ("graphite", include_str!("builtin/graphite.theme")),
    ("orchid", include_str!("builtin/orchid.theme")),
    ("nightshift", include_str!("builtin/nightshift.theme")),
    ("paper", include_str!("builtin/paper.theme")),
    ("meadow", include_str!("builtin/meadow.theme")),
    ("porcelain", include_str!("builtin/porcelain.theme")),
    ("sandstone", include_str!("builtin/sandstone.theme")),
    ("beacon", include_str!("builtin/beacon.theme")),
    ("dracula", include_str!("builtin/dracula.theme")),
    (
        "challenger-deep",
        include_str!("builtin/challenger-deep.theme"),
    ),
    ("panda-night", include_str!("builtin/panda-night.theme")),
    ("neon-dusk", include_str!("builtin/neon-dusk.theme")),
    ("deep-purple", include_str!("builtin/deep-purple.theme")),
];

/// What `auto` draws in until another light or dark theme has been chosen.
pub const DEFAULT_LIGHT_THEME: &str = "edom-light";
pub const DEFAULT_DARK_THEME: &str = "edom-dark";

/// The themes `theme-next` goes through until the owner sets another cycle: the ten made
/// in 2026-11 (decision 0033), dark ones first.
pub const DEFAULT_THEME_CYCLE: [&str; 10] = [
    "ember",
    "abyss",
    "graphite",
    "orchid",
    "nightshift",
    "paper",
    "meadow",
    "porcelain",
    "sandstone",
    "beacon",
];

/// What `load-theme` offers to follow the system.
const AUTO: &str = "auto";

/// The built-in themes, read once.
pub fn builtin_themes() -> &'static [Arc<ThemeSpec>] {
    static THEMES: OnceLock<Vec<Arc<ThemeSpec>>> = OnceLock::new();
    THEMES.get_or_init(|| {
        BUILTIN_FILES
            .iter()
            .map(|(name, text)| {
                let theme = ThemeSpec::parse(text)
                    .unwrap_or_else(|e| panic!("built-in theme {name} does not read: {e}"));
                assert_eq!(
                    theme.name, *name,
                    "built-in theme file named after its theme"
                );
                Arc::new(theme)
            })
            .collect()
    })
}

/// A built-in theme by name.
pub fn builtin_theme(name: &str) -> Option<Arc<ThemeSpec>> {
    builtin_themes().iter().find(|t| t.name == name).cloned()
}

/// What is drawn of the theme besides its settings, `theme` (the theme chosen, or `auto`
/// to follow the system's appearance), `auto-themes` (the light and the dark theme last
/// used: what `auto` draws in) and `theme-cycle`, which are the registry's (decision 0053).
#[derive(Debug, Clone)]
pub(crate) struct ThemeSetting {
    system: Appearance,
    /// The owner's themes, read from the themes directory.
    user: Vec<Arc<ThemeSpec>>,
    /// While `load-theme` reads a name: the prompt's serial and the candidate shown.
    preview: Option<(u64, String)>,
    /// Comments, docstrings and keywords in the family's italic, as the owner's
    /// `modus-themes-italic-constructs`.
    italic_constructs: bool,
    dir: Option<PathBuf>,
    /// An init file chose the theme (`set-theme`): the session's theme does not replace
    /// it at start (decision 0035).
    init_chose: bool,
}

impl Default for ThemeSetting {
    fn default() -> ThemeSetting {
        ThemeSetting {
            system: Appearance::Light,
            user: Vec::new(),
            preview: None,
            italic_constructs: true,
            dir: None,
            init_chose: false,
        }
    }
}

/// What the session keeps of the theme.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavedTheme {
    /// The theme chosen, or `None` for `auto`.
    pub chosen: Option<String>,
    /// The light and dark themes `auto` follows, when not the defaults.
    pub light: Option<String>,
    pub dark: Option<String>,
}

impl Editor {
    /// The appearance the window is to have: the theme's when one is chosen, the system's
    /// for `auto`.
    pub fn theme_choice(&self) -> ThemeChoice {
        let chosen = self.theme_chosen();
        if chosen == AUTO {
            ThemeChoice::Auto
        } else {
            match self.theme_named(&chosen).map(|t| t.kind) {
                Some(Appearance::Dark) => ThemeChoice::Dark,
                _ => ThemeChoice::Light,
            }
        }
    }

    /// Choose the light or the dark theme last used, or follow the system.
    pub fn set_theme_choice(&mut self, choice: ThemeChoice) {
        let name = match choice {
            ThemeChoice::Auto => AUTO.to_owned(),
            ThemeChoice::Light => self.auto_theme(Appearance::Light),
            ThemeChoice::Dark => self.auto_theme(Appearance::Dark),
        };
        let _ = self.load_theme(&name);
    }

    /// The front end says what the system's appearance is (at start and when it changes).
    pub fn set_system_appearance(&mut self, appearance: Appearance) {
        self.theme.system = appearance;
    }

    pub fn system_appearance(&self) -> Appearance {
        self.theme.system
    }

    /// The appearance the window is drawn in: the theme's.
    pub fn appearance(&self) -> Appearance {
        self.theme().kind
    }

    /// The name of the theme chosen, or `auto`: the setting `theme`.
    /// What a theme is, in a line: its kind, whether it is the one chosen, and its
    /// description; for `auto`, the two it follows. What the marginalia package shows beside
    /// a theme (decision 0058). `None` for no theme of that name.
    pub fn theme_summary(&self, name: &str) -> Option<String> {
        if name == AUTO {
            return Some(format!(
                "follow the system: {} and {}",
                self.auto_theme(Appearance::Light),
                self.auto_theme(Appearance::Dark)
            ));
        }
        let chosen = self.theme_chosen();
        let theme = self.themes().into_iter().find(|t| t.name == name)?;
        let mark = if theme.name == chosen {
            ", current"
        } else {
            ""
        };
        Some(format!("{}{mark}  {}", theme.kind.name(), theme.doc))
    }

    pub fn theme_chosen(&self) -> String {
        self.setting_str_in(THEME, None)
            .unwrap_or_else(|| AUTO.to_owned())
    }

    /// The light or the dark theme `auto` draws in: the setting `auto-themes`.
    fn auto_theme(&self, kind: Appearance) -> String {
        let pair = match self.setting_value(AUTO_THEMES) {
            Some(Value::List(items)) => items,
            _ => Vec::new(),
        };
        let at = match kind {
            Appearance::Light => 0,
            Appearance::Dark => 1,
        };
        match pair.get(at) {
            Some(Value::Str(name)) => name.clone(),
            _ => match kind {
                Appearance::Light => DEFAULT_LIGHT_THEME.to_owned(),
                Appearance::Dark => DEFAULT_DARK_THEME.to_owned(),
            },
        }
    }

    /// The theme drawn now: the one previewed while `load-theme` reads a name, else the
    /// one chosen, else for `auto` the light or dark theme last used, by the system's
    /// appearance.
    pub fn theme(&self) -> Arc<ThemeSpec> {
        let name = match &self.theme.preview {
            Some((_, name)) if name != AUTO => name.clone(),
            Some(_) => self.auto_theme_name(),
            None => match self.theme_chosen() {
                chosen if chosen == AUTO => self.auto_theme_name(),
                chosen => chosen,
            },
        };
        self.theme_named(&name)
            .or_else(|| self.theme_named(&self.auto_theme_name()))
            .unwrap_or_else(|| {
                builtin_theme(match self.theme.system {
                    Appearance::Light => DEFAULT_LIGHT_THEME,
                    Appearance::Dark => DEFAULT_DARK_THEME,
                })
                .expect("the default themes are built in")
            })
    }

    fn auto_theme_name(&self) -> String {
        self.auto_theme(self.theme.system)
    }

    /// A theme by name: the owner's, else a built-in one.
    pub fn theme_named(&self, name: &str) -> Option<Arc<ThemeSpec>> {
        self.theme
            .user
            .iter()
            .find(|t| t.name == name)
            .cloned()
            .or_else(|| builtin_theme(name))
    }

    /// Every theme: the built-in ones, then the owner's that do not replace one.
    pub fn themes(&self) -> Vec<Arc<ThemeSpec>> {
        let mut all: Vec<Arc<ThemeSpec>> = builtin_themes()
            .iter()
            .map(|t| self.theme_named(&t.name).unwrap_or_else(|| t.clone()))
            .collect();
        for theme in &self.theme.user {
            if builtin_theme(&theme.name).is_none() {
                all.push(theme.clone());
            }
        }
        all
    }

    /// Choose a theme by name, or `auto` to follow the system; `light` and `dark` are the
    /// light and dark theme used last. A theme chosen becomes the one `auto` uses for its
    /// appearance. A change is a change to the session.
    pub fn load_theme(&mut self, name: &str) -> Result<(), WireError> {
        let name = name.trim();
        let name = match name.to_ascii_lowercase().as_str() {
            "light" => self.auto_theme(Appearance::Light),
            "dark" => self.auto_theme(Appearance::Dark),
            lower => lower.to_owned(),
        };
        self.set_setting(THEME, Value::Str(name))
    }

    /// Switch to the light or dark theme last used, whichever is not shown now. The theme
    /// no longer follows the system.
    pub fn toggle_theme(&mut self) {
        let next = match self.appearance() {
            Appearance::Light => self.auto_theme(Appearance::Dark),
            Appearance::Dark => self.auto_theme(Appearance::Light),
        };
        let _ = self.load_theme(&next);
    }

    /// The themes `theme-next` and `theme-previous` go through, in order: the setting
    /// `theme-cycle`.
    pub fn theme_cycle(&self) -> Vec<String> {
        match self.setting_value(THEME_CYCLE) {
            Some(Value::List(items)) => items
                .into_iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Some(s),
                    _ => None,
                })
                .collect(),
            _ => DEFAULT_THEME_CYCLE.map(str::to_owned).to_vec(),
        }
    }

    /// Set the cycle. Every name must be a theme.
    pub fn set_theme_cycle(&mut self, names: Vec<String>) -> Result<(), WireError> {
        if names.is_empty() {
            return Err(WireError::new(BAD_INPUT, "The cycle needs a theme"));
        }
        self.set_setting(
            THEME_CYCLE,
            Value::List(names.into_iter().map(Value::Str).collect()),
        )
    }

    /// Go `by` themes along the cycle from the one shown (from the start when it is not
    /// in the cycle), and choose it. Returns its name.
    pub fn theme_step(&mut self, by: i64) -> Result<String, WireError> {
        let cycle = self.theme_cycle();
        let len = cycle.len() as i64;
        if len == 0 {
            return Err(WireError::new(BAD_INPUT, "The theme cycle is empty"));
        }
        let shown = self.theme().name.clone();
        let next = match cycle.iter().position(|n| *n == shown) {
            Some(at) => (at as i64 + by).rem_euclid(len),
            None if by >= 0 => 0,
            None => len - 1,
        };
        let name = cycle[next as usize].clone();
        self.load_theme(&name)?;
        Ok(name)
    }

    /// Choose a theme of the cycle at random, not the one shown. Returns its name.
    pub fn theme_random(&mut self) -> Result<String, WireError> {
        use std::hash::{BuildHasher, Hasher};
        let shown = self.theme().name.clone();
        let others: Vec<String> = self
            .theme_cycle()
            .into_iter()
            .filter(|n| *n != shown)
            .collect();
        if others.is_empty() {
            return self.theme_step(0);
        }
        // A random number from the standard library: a new hasher's keys are random.
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_usize(others.len());
        let name = others[(hasher.finish() % others.len() as u64) as usize].clone();
        self.load_theme(&name)?;
        Ok(name)
    }

    /// Set the light and dark theme `auto` follows: the setting `auto-themes`.
    pub fn set_auto_themes(&mut self, light: &str, dark: &str) -> Result<(), WireError> {
        self.set_setting(
            AUTO_THEMES,
            Value::List(vec![
                Value::Str(light.to_owned()),
                Value::Str(dark.to_owned()),
            ]),
        )
    }

    /// Whether comments, docstrings and keywords are drawn in italic.
    pub fn italic_constructs(&self) -> bool {
        self.theme.italic_constructs
    }

    pub fn set_italic_constructs(&mut self, on: bool) {
        self.theme.italic_constructs = on;
    }

    /// Read the owner's themes from `dir` (every `*.theme` file in it), now and on
    /// `theme-reload`. A file that does not read is left out and said in the echo area
    /// and `*Messages*`; one with text under 4.5:1 is loaded and said too. Returns how
    /// many were loaded.
    pub fn set_themes_dir(&mut self, dir: impl Into<PathBuf>) -> usize {
        self.theme.dir = Some(dir.into());
        self.reload_themes()
    }

    /// Read the themes directory again.
    pub fn reload_themes(&mut self) -> usize {
        let Some(dir) = self.theme.dir.clone() else {
            return 0;
        };
        let (themes, problems) = read_theme_dir(&dir);
        self.theme.user = themes;
        let loaded = self.theme.user.len();
        for problem in problems {
            self.set_message(problem);
        }
        loaded
    }

    /// The session's part.
    pub(crate) fn saved_theme(&self) -> SavedTheme {
        let other = |name: &str, default: &str| (name != default).then(|| name.to_owned());
        SavedTheme {
            chosen: Some(self.theme_chosen()).filter(|c| c != AUTO),
            light: other(&self.auto_theme(Appearance::Light), DEFAULT_LIGHT_THEME),
            dark: other(&self.auto_theme(Appearance::Dark), DEFAULT_DARK_THEME),
        }
    }

    /// Restore the session's part. Names of themes that are gone are passed over.
    /// The init file chose the theme while it loaded: the theme the session kept does not
    /// replace it when the session is restored (decision 0035). The host calls this.
    pub fn note_theme_from_init(&mut self) {
        self.theme.init_chose = true;
    }

    pub(crate) fn restore_theme(&mut self, saved: &SavedTheme) {
        let mut pair = [
            self.auto_theme(Appearance::Light),
            self.auto_theme(Appearance::Dark),
        ];
        for (name, kind, at) in [
            (&saved.light, Appearance::Light, 0),
            (&saved.dark, Appearance::Dark, 1),
        ] {
            if let Some(theme) = name.as_deref().and_then(|n| self.theme_named(n)) {
                if theme.kind == kind {
                    pair[at] = theme.name.clone();
                }
            }
        }
        if pair
            != [
                self.auto_theme(Appearance::Light),
                self.auto_theme(Appearance::Dark),
            ]
        {
            let [light, dark] = pair;
            let _ = self.set_auto_themes(&light, &dark);
        }
        if self.theme.init_chose {
            return;
        }
        match saved.chosen.as_deref() {
            // "light" and "dark": what sessions of the first two themes kept.
            Some(name) if self.theme_named(name).is_some() || matches!(name, "light" | "dark") => {
                let _ = self.load_theme(name);
            }
            _ => {
                if self.theme_chosen() != AUTO {
                    let _ = self.set_setting(THEME, Value::Str(AUTO.to_owned()));
                }
            }
        }
    }

    /// After every command: while `load-theme` reads a name, show the selected candidate;
    /// once its prompt has closed, the theme chosen (or kept) is shown again.
    pub(crate) fn theme_after_command(&mut self) {
        let Some((serial, _)) = &self.theme.preview else {
            return;
        };
        let serial = *serial;
        let selected = match self.minibuffer() {
            Some(prompt) if prompt.serial() == serial => {
                prompt.selected_candidate().map(|c| c.text.clone())
            }
            _ => {
                self.theme.preview = None;
                return;
            }
        };
        if let Some(name) = selected.filter(|n| n == AUTO || self.theme_named(n).is_some()) {
            self.theme.preview = Some((serial, name));
        }
    }

    /// The name previewed, while `load-theme` reads one.
    pub fn theme_previewed(&self) -> Option<&str> {
        self.theme.preview.as_ref().map(|(_, name)| name.as_str())
    }

    fn read_theme(&mut self) -> Result<(), WireError> {
        let shown = self.theme().name.clone();
        let mut themes = self.themes();
        // The cycle's order first, then the rest.
        let cycle = self.theme_cycle();
        let place = |t: &Arc<ThemeSpec>| {
            cycle
                .iter()
                .position(|n| *n == t.name)
                .unwrap_or(usize::MAX)
        };
        themes.sort_by_key(place);
        let mut candidates: Vec<Candidate> = themes
            .iter()
            .map(|t| Candidate::new(t.name.clone()))
            .collect();
        candidates.push(Candidate::new(AUTO));
        // The one shown first, so that the preview starts on it.
        if let Some(at) = candidates.iter().position(|c| c.text == shown) {
            let first = candidates.remove(at);
            candidates.insert(0, first);
        }
        self.prompt(
            Prompt::call("Load theme: ", |ed, name| {
                ed.theme.preview = None;
                ed.load_theme(name)?;
                say_theme(ed);
                Ok(AfterPrompt::Done)
            })
            .candidates(candidates)
            .category(crate::minibuffer::Category::Themes)
            .require_match(true)
            .sorted_by_use("themes"),
        )?;
        let serial = self.minibuffer().map_or(0, crate::Minibuffer::serial);
        self.theme.preview = Some((serial, shown));
        Ok(())
    }
}

impl Editor {
    /// What `describe-theme` says of the theme `name`: its doc, its kind and where it was
    /// read from, then each colour of [`COLOR_NAMES`] and each syntax face, by the names a
    /// theme file gives them (the names a face's colour may take, decision 0149).
    pub fn describe_theme_page(&self, name: &str) -> Option<crate::help::HelpText> {
        let theme = self.theme_named(name)?;
        let mut page = crate::help::HelpText::new();
        page.line(&format!("Theme: {}", theme.name));
        page.line("");
        page.line(&theme.doc);
        page.line("");
        let kind = if theme.is_dark() { "dark" } else { "light" };
        match &theme.path {
            Some(path) => page.line(&format!("A {kind} theme, read from {}.", path.display())),
            None => page.line(&format!("A {kind} theme, built in.")),
        };
        page.line("");
        page.line("Colours:");
        let faces: Vec<(String, FaceStyle)> = edom_syntax::Face::ALL
            .into_iter()
            .map(|face| (face.name().replace('.', "-"), theme.face(face)))
            .collect();
        let width = COLOR_NAMES
            .iter()
            .map(|n| n.len())
            .chain(faces.iter().map(|(n, _)| n.len()))
            .max()
            .unwrap_or(0);
        for color in COLOR_NAMES {
            if let Some(rgb) = theme.palette.get(color) {
                page.line(&format!("  {color:<width$}  #{rgb:06x}"));
            }
        }
        page.line("");
        page.line("Syntax faces:");
        for (face, style) in &faces {
            let mut words = format!("#{:06x}", style.color);
            if style.italic {
                words.push_str(" italic");
            }
            if style.bold {
                words.push_str(" bold");
            }
            page.line(&format!("  {face:<width$}  {words}"));
        }
        Some(page)
    }
}

/// The most of a theme file that is read (R72).
const THEME_FILE_LIMIT: u64 = 256 * 1024;

/// `O_NONBLOCK`: opening a FIFO does not wait for a writer.
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(not(target_os = "macos"))]
const O_NONBLOCK: i32 = 0o4000;

// See spec/engine/faces-themes#R72.
// See spec/engine/faces-themes#R76.
/// The text of the theme file at `path`, or what to say of it: only a regular file (a link
/// to one is followed) is read, never one that blocks (a FIFO) or never ends (a device), and
/// at most [`THEME_FILE_LIMIT`] + 1 bytes of it, whatever its size said before.
fn read_theme_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let shown = path.display();
    let not_a_file = || format!("Theme {shown}: not a file; not loaded");
    let larger = || format!("Theme {shown} is larger than 256 KiB; not loaded");
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(not_a_file()),
        Ok(meta) if meta.len() > THEME_FILE_LIMIT => return Err(larger()),
        Ok(_) => {}
        Err(error) => return Err(format!("Theme {shown}: {error}")),
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("Theme {shown}: {error}"))?;
    // What was opened, not what was looked at before.
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(not_a_file());
    }
    let mut bytes = Vec::new();
    file.take(THEME_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Theme {shown}: {error}"))?;
    if bytes.len() as u64 > THEME_FILE_LIMIT {
        return Err(larger());
    }
    String::from_utf8(bytes).map_err(|_| {
        let error = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        );
        format!("Theme {shown}: {error}")
    })
}

/// The themes of `dir`'s `*.theme` files, by file name, and what to say of those that do not
/// read or that are hard to read.
fn read_theme_dir(dir: &Path) -> (Vec<Arc<ThemeSpec>>, Vec<String>) {
    let mut themes: Vec<Arc<ThemeSpec>> = Vec::new();
    let mut problems = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (themes, problems);
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "theme"))
        .collect();
    paths.sort();
    for path in paths.into_iter().take(256) {
        let shown = path.display();
        let text = match read_theme_file(&path) {
            Ok(text) => text,
            Err(problem) => {
                problems.push(problem);
                continue;
            }
        };
        match ThemeSpec::parse(&text) {
            Ok(mut theme) => {
                if themes.iter().any(|t| t.name == theme.name) {
                    problems.push(format!(
                        "Theme {shown}: another file already names {}; not loaded",
                        theme.name
                    ));
                    continue;
                }
                let low = theme.contrast_problems();
                if !low.is_empty() {
                    problems.push(format!(
                        "Theme {} has text under 4.5:1 contrast: {}",
                        theme.name,
                        low.join("; ")
                    ));
                }
                theme.path = Some(path.clone());
                themes.push(Arc::new(theme));
            }
            Err(error) => problems.push(format!("Theme {shown} not loaded: {error}")),
        }
    }
    (themes, problems)
}

fn say_theme(ed: &mut Editor) {
    let text = match ed.theme_choice() {
        ThemeChoice::Auto => format!(
            "Theme: auto ({} now: {})",
            ed.appearance().name(),
            ed.theme().name
        ),
        _ => format!("Theme: {}", ed.theme().name),
    };
    ed.set_message(text);
}

/// The strings of a command's arguments: each a string, or one list of strings.
fn names(args: &[Value]) -> Result<Vec<String>, WireError> {
    let flat: Vec<&Value> = match args {
        [Value::List(items)] => items.iter().collect(),
        _ => args.iter().collect(),
    };
    flat.into_iter()
        .map(|v| match v {
            Value::Str(s) => Ok(s.clone()),
            other => Err(WireError::new(
                BAD_INPUT,
                format!("theme names are strings, not {other:?}"),
            )),
        })
        .collect()
}

/// The settings.
pub const THEME: &str = "theme";
pub const AUTO_THEMES: &str = "auto-themes";
pub const THEME_CYCLE: &str = "theme-cycle";

/// `theme` changed: it must name a theme or `auto`; a theme chosen becomes the one `auto`
/// uses for its appearance. An init file's choice wins over the session's (decision 0035).
fn apply_theme(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    let name = ed.theme_chosen();
    if ed.setting_origin_now(None).is_init() {
        ed.theme.init_chose = true;
    }
    if name != AUTO {
        let theme = ed.theme_named(&name).ok_or_else(|| {
            WireError::new(
                BAD_INPUT,
                format!("No theme named {name}; M-x load-theme lists them"),
            )
        })?;
        if ed.auto_theme(theme.kind) != name {
            let (light, dark) = match theme.kind {
                Appearance::Light => (name.clone(), ed.auto_theme(Appearance::Dark)),
                Appearance::Dark => (ed.auto_theme(Appearance::Light), name.clone()),
            };
            ed.set_auto_themes(&light, &dark)?;
        }
    }
    ed.note_session_change();
    Ok(())
}

/// `auto-themes` changed: a light theme and a dark one.
fn apply_auto_themes(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    let pair = match ed.setting_value(AUTO_THEMES) {
        Some(Value::List(items)) => items,
        _ => Vec::new(),
    };
    let [Value::Str(light), Value::Str(dark)] = pair.as_slice() else {
        return Err(WireError::new(
            BAD_INPUT,
            "auto-themes takes a light theme and a dark theme",
        ));
    };
    for (name, kind) in [(light, Appearance::Light), (dark, Appearance::Dark)] {
        let theme = ed
            .theme_named(name)
            .ok_or_else(|| WireError::new(BAD_INPUT, format!("No theme named {name}")))?;
        if theme.kind != kind {
            return Err(WireError::new(
                BAD_INPUT,
                format!(
                    "{name} is a {} theme, not a {} one",
                    theme.kind.name(),
                    kind.name()
                ),
            ));
        }
    }
    ed.note_session_change();
    Ok(())
}

/// `theme-cycle` changed: every name must be a theme.
fn apply_theme_cycle(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    if let Some(unknown) = ed
        .theme_cycle()
        .into_iter()
        .find(|n| ed.theme_named(n).is_none())
    {
        return Err(WireError::new(
            BAD_INPUT,
            format!("No theme named {unknown}"),
        ));
    }
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    use crate::package::SettingKind;
    use crate::settings::spec;
    use edom_protocol::Effect::Local;
    ed.define_core_setting(
        spec(
            THEME,
            SettingKind::Str,
            Value::Str(AUTO.to_owned()),
            "The theme, by name, or auto to follow the system's appearance with the light and \
             dark theme of auto-themes. A theme chosen becomes the one auto uses for its \
             appearance. M-x load-theme reads one with a preview.",
        ),
        Some(apply_theme),
    );
    ed.define_core_setting(
        spec(
            AUTO_THEMES,
            SettingKind::ListOf(&SettingKind::Str),
            Value::List(vec![
                Value::Str(DEFAULT_LIGHT_THEME.to_owned()),
                Value::Str(DEFAULT_DARK_THEME.to_owned()),
            ]),
            "The light and the dark theme auto follows the system's appearance with: (LIGHT \
             DARK). Choosing a theme also makes it the one of its kind.",
        ),
        Some(apply_auto_themes),
    );
    ed.define_core_setting(
        spec(
            THEME_CYCLE,
            SettingKind::ListOf(&SettingKind::Str),
            Value::List(
                DEFAULT_THEME_CYCLE
                    .iter()
                    .map(|n| Value::Str((*n).to_owned()))
                    .collect(),
            ),
            "The themes theme-next and theme-previous go through, in order.",
        ),
        Some(apply_theme_cycle),
    );
    ed.define_command(
        Command::new(
            "load-theme",
            Local,
            "Choose the theme by name, or \"auto\" to follow the system's appearance with the \
             light and dark theme used last (\"light\" and \"dark\" are those two). Without an \
             argument, read one in the minibuffer, showing each candidate as it is selected: \
             RET keeps it, C-g puts back the theme there was. Web pages are told the theme's \
             appearance. From an init file: (run-command \"load-theme\" \"ember\").",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(name)) => {
                ed.load_theme(name)?;
                say_theme(ed);
                Ok(())
            }
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("load-theme takes a name, not {other:?}"),
            )),
            None => ed.read_theme(),
        }),
    );
    ed.define_command(
        Command::new(
            "toggle-theme",
            Local,
            "Switch between the light and the dark theme used last: the other one than is \
             shown now. The theme no longer follows the system's appearance until \
             (load-theme \"auto\").",
            here!(),
        )
        .run(|ed, _| {
            ed.toggle_theme();
            say_theme(ed);
            Ok(())
        }),
    );
    ed.define_command(Command::new("theme-next", Local, "Choose the next theme of the cycle (the setting theme-cycle; the ten built-in ones made \
         for edom by default), from the one shown.", here!()).run(|ed, _| {
            ed.theme_step(1)?;
            say_theme(ed);
            Ok(())
        }));
    ed.define_command(
        Command::new(
            "theme-previous",
            Local,
            "Choose the previous theme of the cycle, from the one shown.",
            here!(),
        )
        .run(|ed, _| {
            ed.theme_step(-1)?;
            say_theme(ed);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "theme-random",
            Local,
            "Choose a theme of the cycle at random, other than the one shown.",
            here!(),
        )
        .run(|ed, _| {
            ed.theme_random()?;
            say_theme(ed);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "set-theme-cycle",
            Local,
            "Set the themes theme-next and theme-previous go through, in order: names, or one \
             list of names. From an init file: (run-command \"set-theme-cycle\" \"paper\" \
             \"ember\").",
            here!(),
        )
        .run(|ed, inv| {
            let names = names(&inv.args)?;
            ed.set_theme_cycle(names)?;
            ed.set_message(format!("Theme cycle: {}", ed.theme_cycle().join(" ")));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "set-auto-themes",
            Local,
            "Set the light and the dark theme \"auto\" follows the system's appearance with: \
             (run-command \"set-auto-themes\" \"paper\" \"ember\"). Choosing a theme also makes \
             it the one of its kind.",
            here!(),
        )
        .run(|ed, inv| match names(&inv.args)?.as_slice() {
            [light, dark] => {
                ed.set_auto_themes(light, dark)?;
                say_theme(ed);
                Ok(())
            }
            _ => Err(WireError::new(
                BAD_INPUT,
                "set-auto-themes takes a light theme and a dark theme",
            )),
        }),
    );
    ed.define_command(
        Command::new(
            "toggle-italic-constructs",
            Local,
            "Draw comments, docstrings and keywords in the font's italic or not (on by default, \
             as modus-themes-italic-constructs). With an argument, #t or #f, set it.",
            here!(),
        )
        .run(|ed, inv| {
            let on = match inv.args.first() {
                Some(Value::Bool(on)) => *on,
                None => !ed.italic_constructs(),
                Some(other) => {
                    return Err(WireError::new(
                        BAD_INPUT,
                        format!("toggle-italic-constructs takes #t or #f, not {other:?}"),
                    ))
                }
            };
            ed.set_italic_constructs(on);
            ed.set_message(format!(
                "Italic constructs {}",
                if on { "on" } else { "off" }
            ));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "describe-theme",
            edom_protocol::Effect::Pure,
            "Read a theme's name in the minibuffer and say in *Help* what it is for, whether \
             it is light or dark, where it was read from, and each of its colours and syntax \
             faces by the names a theme file gives them. Given a name as an argument, does \
             not read one.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(name)) => match ed.describe_theme_page(name) {
                Some(page) => ed.show_help(page),
                None => Err(WireError::new(
                    BAD_INPUT,
                    format!("No theme named {name}; M-x load-theme lists them"),
                )),
            },
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("describe-theme takes a theme's name, not {other:?}"),
            )),
            None => {
                let candidates = ed
                    .themes()
                    .iter()
                    .map(|t| Candidate::new(t.name.clone()))
                    .collect();
                ed.prompt(
                    Prompt::new(
                        "Describe theme: ",
                        crate::minibuffer::PromptAction::Command("describe-theme".to_owned()),
                    )
                    .candidates(candidates)
                    .category(crate::minibuffer::Category::Themes)
                    .require_match(true)
                    .keep_order(),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "theme-reload",
            Local,
            "Read the owner's themes again from the themes directory (~/Library/Application \
             Support/edom/themes in the app). Files that do not read are said in *Messages*.",
            here!(),
        )
        .run(|ed, _| {
            let loaded = ed.reload_themes();
            ed.set_message(format!("{loaded} theme files loaded"));
            Ok(())
        }),
    );
}

#[cfg(test)]
mod tests;
