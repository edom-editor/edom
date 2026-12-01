//! Faces (decisions 0087, 0149): the names the `face` text property takes, each defined as
//! Emacs's `defface` defines one and drawn in colours of the theme.
//!
//! - **A face is defined** with a [`FaceSpec`]: its name, what it is for, the face it
//!   inherits from, and what it sets itself: a foreground, a background, italic, bold. A
//!   colour is relative to the theme ([`FaceColor`]): one of the theme's own (`error`,
//!   `diff-added`, a syntax face's `keyword`), a colour for light themes and one for dark
//!   ones (Emacs's display conditions), or a hue tinted into the theme's background only as
//!   far as keeps the text readable.
//! - **The core's faces** are the syntax faces (`keyword`, `string`, `comment`, ...; the
//!   highlighter's, styled by the theme), the faces of diffs and of the section renderer's
//!   buffers (`diff-added`, `section-heading`, `shadow`), transient's, `match`, and the mode line's
//!   (`mode-line-error`, `mode-line-warning`, `mode-line-success`). A package defines its own in
//!   `enable` (`ed.define_face`, recorded against it and gone when it is disabled), the
//!   control Lisp with `defface`. A later definition of a name replaces the earlier.
//! - **Resolved** against the current theme ([`Editor::face_table`]): each face's
//!   foreground, background, italic and bold, after inheritance. The engine draws any face
//!   the table has; a name it lacks leaves the text as it was.
//!
//! `describe-face` reads one in the minibuffer (category `face`, which marginalia annotates
//! with its colours) and says what it is in `*Help*`; `list-faces-display` lists them all in
//! `*Faces*`, each with a sample drawn in it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{Effect, Value, WireError};
use edom_syntax::Face;

use crate::command::Command;
use crate::editor::Editor;
use crate::help::HelpText;
use crate::here;
use crate::minibuffer::{Category, Prompt, PromptAction, BAD_INPUT};
use crate::theme::{contrast, ThemeSpec, Underline};

/// The buffer `list-faces-display` writes.
pub const FACES_BUFFER: &str = "*Faces*";

/// What `list-faces-display` draws in each face.
const SAMPLE: &str = "abcdefghijklm NOPQRSTUVWXYZ 0123";

/// How deep inheritance is followed: a cycle stops there.
const MAX_INHERIT: usize = 16;

/// A colour of a face, relative to the theme it is drawn in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FaceColor {
    /// One of the theme's colours, by the name a theme file gives it (`error`, `success`,
    /// `diff-added`, `heading`, `dim`; `M-x describe-theme` lists them), or a syntax face's
    /// (`keyword`, `string`).
    Theme(String),
    /// One colour on light themes and another on dark ones, `0xRRGGBB`: Emacs's display
    /// conditions `((background light))` and `((background dark))`.
    Fixed { light: u32, dark: u32 },
    /// A background: the light or the dark hue, mixed into the theme's background only as
    /// far as keeps the theme's text readable on it (4.6:1). Agda's goals and problems.
    Tint { light: u32, dark: u32 },
}

impl FaceColor {
    /// The theme's colour named `name` ([`FaceColor::Theme`]).
    pub fn theme(name: &str) -> FaceColor {
        FaceColor::Theme(name.to_owned())
    }
}

/// A face's definition: what Emacs's `defface` says of one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FaceSpec {
    pub name: String,
    pub doc: String,
    /// The face whose attributes it takes where it sets none itself (Emacs's `:inherit`).
    pub inherit: Option<String>,
    pub foreground: Option<FaceColor>,
    pub background: Option<FaceColor>,
    pub italic: Option<bool>,
    pub bold: Option<bool>,
    /// An underline and its colour (Emacs's `:underline (:style wave :color ...)`).
    pub underline: Option<(Underline, FaceColor)>,
}

impl FaceSpec {
    /// A face named `name` that sets nothing yet.
    pub fn new(name: impl Into<String>, doc: impl Into<String>) -> FaceSpec {
        FaceSpec {
            name: name.into(),
            doc: doc.into(),
            inherit: None,
            foreground: None,
            background: None,
            italic: None,
            bold: None,
            underline: None,
        }
    }

    pub fn inherit(mut self, face: impl Into<String>) -> FaceSpec {
        self.inherit = Some(face.into());
        self
    }

    pub fn foreground(mut self, color: FaceColor) -> FaceSpec {
        self.foreground = Some(color);
        self
    }

    pub fn background(mut self, color: FaceColor) -> FaceSpec {
        self.background = Some(color);
        self
    }

    pub fn italic(mut self, on: bool) -> FaceSpec {
        self.italic = Some(on);
        self
    }

    pub fn bold(mut self, on: bool) -> FaceSpec {
        self.bold = Some(on);
        self
    }

    /// Underline the face's text in `style` and `color`: a wavy one is drawn as the
    /// theme's `spell-underline` says (a wave, a line or dots).
    pub fn underline(mut self, style: Underline, color: FaceColor) -> FaceSpec {
        self.underline = Some((style, color));
        self
    }
}

impl FaceSpec {
    /// The face the Lisp's `defface` defines (protocol 18's `define-face`): each colour one
    /// string, `#rrggbb` or the name of one of the theme's colours, or two `#rrggbb`, for
    /// light and dark themes.
    pub fn from_lisp(
        name: String,
        doc: String,
        inherit: Option<String>,
        foreground: &[String],
        background: &[String],
        italic: Option<bool>,
        bold: Option<bool>,
    ) -> Result<FaceSpec, WireError> {
        let color = |what: &str, values: &[String]| -> Result<Option<FaceColor>, WireError> {
            let bad = |v: &str| {
                WireError::new(
                    BAD_INPUT,
                    format!("{name}: {what} {v:?} is neither #rrggbb nor a theme's colour"),
                )
            };
            match values {
                [] => Ok(None),
                [one] => match crate::theme::parse_color(one) {
                    Some(rgb) => Ok(Some(FaceColor::Fixed {
                        light: rgb,
                        dark: rgb,
                    })),
                    None if crate::theme::COLOR_NAMES.contains(&one.as_str())
                        || syntax_face(one).is_some() =>
                    {
                        Ok(Some(FaceColor::Theme(one.clone())))
                    }
                    None => Err(bad(one)),
                },
                [light, dark] => {
                    let light = crate::theme::parse_color(light).ok_or_else(|| bad(light))?;
                    let dark = crate::theme::parse_color(dark).ok_or_else(|| bad(dark))?;
                    Ok(Some(FaceColor::Fixed { light, dark }))
                }
                _ => Err(WireError::new(
                    BAD_INPUT,
                    format!("{name}: {what} takes one colour, or one for light and one for dark"),
                )),
            }
        };
        Ok(FaceSpec {
            foreground: color("foreground", foreground)?,
            background: color("background", background)?,
            name,
            doc,
            inherit,
            italic,
            bold,
            underline: None,
        })
    }
}

/// A face as one theme draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ResolvedFace {
    /// `0xRRGGBB`; `None` leaves the text's colour.
    pub foreground: Option<u32>,
    pub background: Option<u32>,
    pub italic: bool,
    pub bold: bool,
    /// Its underline and the underline's colour, `0xRRGGBB`.
    pub underline: Option<(Underline, u32)>,
}

/// Every face as one theme draws it ([`Editor::face_table`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaceTable {
    faces: HashMap<String, ResolvedFace>,
}

impl FaceTable {
    /// The faces of `specs` (in the order defined: a later one of a name wins) drawn in
    /// `theme`; with `italic_constructs` comments, docstrings and keywords in italic
    /// (decision 0032).
    pub fn resolve(specs: &[FaceSpec], theme: &ThemeSpec, italic_constructs: bool) -> FaceTable {
        let by_name: HashMap<&str, &FaceSpec> =
            specs.iter().map(|s| (s.name.as_str(), s)).collect();
        let faces = by_name
            .keys()
            .map(|name| {
                let face = resolve_one(name, &by_name, theme, italic_constructs, 0);
                ((*name).to_owned(), face)
            })
            .collect();
        FaceTable { faces }
    }

    /// The core's own faces drawn in `theme`: what a renderer with no editor draws.
    pub fn core(theme: &ThemeSpec, italic_constructs: bool) -> FaceTable {
        FaceTable::resolve(&core_faces(), theme, italic_constructs)
    }

    /// The face named `name`, if there is one.
    pub fn get(&self, name: &str) -> Option<&ResolvedFace> {
        self.faces.get(name)
    }

    /// Every face, by name, in no order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ResolvedFace)> {
        self.faces.iter().map(|(name, face)| (name.as_str(), face))
    }

    pub fn len(&self) -> usize {
        self.faces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }
}

/// The syntax face named `name`, if it is one.
fn syntax_face(name: &str) -> Option<Face> {
    Face::ALL.into_iter().find(|face| face.name() == name)
}

/// `name`'s face in `theme`: what it inherits, under what it sets itself.
fn resolve_one(
    name: &str,
    specs: &HashMap<&str, &FaceSpec>,
    theme: &ThemeSpec,
    italic_constructs: bool,
    depth: usize,
) -> ResolvedFace {
    let Some(spec) = specs.get(name) else {
        return ResolvedFace::default();
    };
    // A syntax face starts from the theme's style for it.
    let mut face = match syntax_face(name) {
        Some(syntax) => {
            let style = theme.face(syntax);
            let construct = matches!(syntax, Face::Comment | Face::Docstring | Face::Keyword);
            ResolvedFace {
                foreground: Some(style.color),
                background: None,
                italic: style.italic || (italic_constructs && construct),
                bold: style.bold,
                underline: None,
            }
        }
        None => ResolvedFace::default(),
    };
    if let Some(parent) = &spec.inherit {
        if depth < MAX_INHERIT && parent != name {
            let base = resolve_one(parent, specs, theme, italic_constructs, depth + 1);
            face = ResolvedFace {
                foreground: face.foreground.or(base.foreground),
                background: face.background.or(base.background),
                italic: face.italic || base.italic,
                bold: face.bold || base.bold,
                underline: face.underline.or(base.underline),
            };
        }
    }
    let color = |c: &FaceColor, under: bool| color_in(c, theme, under);
    if let Some(c) = &spec.foreground {
        face.foreground = color(c, false).or(face.foreground);
    }
    if let Some(c) = &spec.background {
        face.background = color(c, true).or(face.background);
    }
    if let Some(italic) = spec.italic {
        face.italic = italic;
    }
    if let Some(bold) = spec.bold {
        face.bold = bold;
    }
    if let Some((style, c)) = &spec.underline {
        if let Some(rgb) = color(c, false).or(face.foreground) {
            face.underline = Some((*style, rgb));
        }
    }
    face
}

/// `color` in `theme`. `None` for a theme colour that has no such name.
fn color_in(color: &FaceColor, theme: &ThemeSpec, _background: bool) -> Option<u32> {
    let dark = theme.is_dark();
    match color {
        FaceColor::Theme(name) => theme
            .palette
            .get(name)
            .or_else(|| syntax_face(name).map(|face| theme.face(face).color)),
        FaceColor::Fixed { light, dark: d } => Some(if dark { *d } else { *light }),
        FaceColor::Tint { light, dark: d } => {
            let hue = if dark { *d } else { *light };
            Some(tint(
                theme.palette.background,
                hue,
                theme.palette.foreground,
            ))
        }
    }
}

/// The contrast a tint keeps its text at: AA's 4.5:1 and a margin over it, so that text on
/// a tinted background still reads at AA once drawn (decision 0149).
pub const TINT_CONTRAST: f64 = 4.6;

/// `hue` mixed into `background` in sixteenths, as much of it as keeps `text` at
/// [`TINT_CONTRAST`] or more on the mix; the background itself if none does.
pub fn tint(background: u32, hue: u32, text: u32) -> u32 {
    let mix = |t: u32| {
        let channel = |shift: u32| {
            let (b, h) = ((background >> shift) & 0xFF, (hue >> shift) & 0xFF);
            (b * (16 - t) + h * t) / 16
        };
        (channel(16) << 16) | (channel(8) << 8) | channel(0)
    };
    (1..=16)
        .rev()
        .map(mix)
        .find(|c| contrast(text, *c) >= TINT_CONTRAST)
        .unwrap_or(background)
}

/// What a syntax face is for.
fn syntax_doc(face: Face) -> &'static str {
    match face {
        Face::Keyword => "Keywords of a language (font-lock-keyword-face).",
        Face::String => "Strings (font-lock-string-face).",
        Face::Comment => "Comments (font-lock-comment-face).",
        Face::Type => "Names of types (font-lock-type-face).",
        Face::Function => {
            "Names of functions where they are defined or called (font-lock-function-name-face)."
        }
        Face::Constant => "Constants (font-lock-constant-face).",
        Face::Number => "Numbers (font-lock-number-face).",
        Face::Operator => "Operators (font-lock-operator-face).",
        Face::Punctuation => "Punctuation and brackets (font-lock-punctuation-face).",
        Face::VariableBuiltin => "Variables a language defines, as self (font-lock-builtin-face).",
        Face::Attribute => "Attributes and annotations (font-lock-preprocessor-face).",
        Face::Heading => "Headings of markup: Markdown, Typst, LaTeX sections.",
        Face::Builtin => "Built-in functions and macros (font-lock-builtin-face).",
        Face::Escape => "Escapes in strings (font-lock-escape-face).",
        Face::Link => "Links and URLs in markup (link).",
        Face::Raw => "Code in markup: raw spans and blocks.",
        Face::Emphasis => "Emphasised text in markup (italic).",
        Face::Strong => "Strong text in markup (bold).",
        Face::Docstring => "Documentation comments and docstrings (font-lock-doc-face).",
        Face::Property => "Fields and properties (font-lock-property-name-face).",
    }
}

/// The core's faces: the syntax faces, those of diffs and of the section renderer's
/// buffers ([`crate::section::face`]), and `match`.
pub fn core_faces() -> Vec<FaceSpec> {
    let syntax = Face::ALL
        .into_iter()
        .map(|face| FaceSpec::new(face.name(), syntax_doc(face)));
    let theme = |name: &str, doc: &str, color: &str| {
        FaceSpec::new(name, doc).foreground(FaceColor::theme(color))
    };
    let palette = [
        theme("diff-added", "Added lines in diffs.", "diff-added"),
        theme("diff-removed", "Removed lines in diffs.", "diff-removed"),
        theme(
            "diff-hunk-heading",
            "The headings of a diff's hunks.",
            "diff-changed",
        ),
        theme(
            "diff-file-heading",
            "The headings of a diff's files.",
            "heading",
        ),
        theme(
            crate::section::face::HEADING,
            "Section headings in the buffers written as sections, and in menus.",
            "heading",
        ),
        theme(
            crate::section::face::DIM,
            "What recedes: hints and placeholders in section buffers and menus (Emacs's shadow).",
            "dim",
        ),
        theme(
            crate::transient::KEY_FACE,
            "The keys of a transient menu's arguments.",
            "diff-changed",
        ),
        theme(
            crate::transient::VALUE_FACE,
            "The value of a transient menu's argument that is on.",
            "bookmark",
        ),
        FaceSpec::new("match", "Behind the match a query-replace asks about.")
            .background(FaceColor::theme("match")),
        // The mode line's segments' (decision 0150).
        theme(
            "mode-line-error",
            "What is wrong, on the mode line: the count of errors.",
            "error",
        ),
        theme(
            "mode-line-warning",
            "What wants a look, on the mode line: the count of warnings.",
            "amber",
        ),
        theme(
            "mode-line-success",
            "What is well, on the mode line: an environment loaded.",
            "success",
        ),
    ];
    syntax.chain(palette).collect()
}

/// A face as `describe-face` and `list-faces-display` say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceInfo {
    pub name: String,
    pub doc: String,
    /// Its foreground, `0xRRGGBB`, if it sets one.
    pub color: Option<u32>,
    pub background: Option<u32>,
    pub italic: bool,
    pub bold: bool,
    /// The package that defined it; `None` for the core's and the Lisp's.
    pub package: Option<&'static str>,
}

impl FaceInfo {
    /// Its colours and style in words: `#f494b4 italic`, `on #d6e9f8`.
    pub fn colors(&self) -> String {
        let mut words = Vec::new();
        if let Some(color) = self.color {
            words.push(format!("#{color:06x}"));
        }
        if let Some(background) = self.background {
            words.push(format!("on #{background:06x}"));
        }
        if self.italic {
            words.push("italic".to_owned());
        }
        if self.bold {
            words.push("bold".to_owned());
        }
        if words.is_empty() {
            words.push("the text's own".to_owned());
        }
        words.join(" ")
    }
}

/// The faces defined, in order, each with the package that defined it, and the table of
/// the last theme they were resolved against.
pub(crate) struct Faces {
    specs: Vec<(Option<&'static str>, FaceSpec)>,
    /// The Lisp's faces, kept apart: they go when the Lisp forgets its definitions. Each
    /// with the Lisp package that defined it (`define-face`'s `package`), if one did.
    lisp: Vec<(Option<String>, FaceSpec)>,
    /// Counts the changes to the definitions.
    generation: u64,
    cache: Mutex<Option<(FaceKey, Arc<FaceTable>)>>,
    /// Which Lisp faces are hidden, as of a generation: worked out once per change, not at
    /// every call (spec/engine/faces-themes.md#R85).
    hidden: Mutex<Option<(u64, Vec<usize>)>>,
}

/// What a resolved table depends on: the theme (the same one, not an equal one), the
/// italic of constructs and the definitions' generation.
#[derive(Clone)]
struct FaceKey {
    theme: Arc<ThemeSpec>,
    italic_constructs: bool,
    generation: u64,
    /// Which Lisp faces are left out: their package is disabled (R69).
    hidden: Vec<usize>,
}

impl FaceKey {
    fn same(&self, other: &FaceKey) -> bool {
        Arc::ptr_eq(&self.theme, &other.theme)
            && self.italic_constructs == other.italic_constructs
            && self.generation == other.generation
            && self.hidden == other.hidden
    }
}

/// The most Lisp faces in force at once (R68).
pub const LISP_FACES_MAX: usize = 4096;

/// The most bytes of a face's name and doc that `define-face` takes (R68).
const FACE_NAME_MAX: usize = 128;
const FACE_DOC_MAX: usize = 4096;

impl Default for Faces {
    fn default() -> Faces {
        Faces {
            specs: core_faces().into_iter().map(|s| (None, s)).collect(),
            lisp: Vec::new(),
            generation: 0,
            cache: Mutex::new(None),
            hidden: Mutex::new(None),
        }
    }
}

impl Faces {
    /// Every definition in force, the core's and the packages' first, then the Lisp's
    /// but those at the indices `hidden`.
    fn all(&self, hidden: &[usize]) -> Vec<FaceSpec> {
        self.specs
            .iter()
            .map(|(_, s)| s.clone())
            .chain(
                self.lisp
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !hidden.contains(i))
                    .map(|(_, (_, s))| s.clone()),
            )
            .collect()
    }

    /// Drop the faces package `key` defined.
    pub(crate) fn forget_package(&mut self, key: &str) {
        self.specs.retain(|(owner, _)| *owner != Some(key));
        self.generation += 1;
    }
}

fn check_name(name: &str) -> Result<(), WireError> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'));
    match ok {
        true => Ok(()),
        false => Err(WireError::new(
            BAD_INPUT,
            format!("{name:?} is not a face's name (letters, digits, -, _, / and .)"),
        )),
    }
}

impl Editor {
    /// Define face `spec` (Emacs's `defface`) for the package whose code runs now, or for
    /// the core: recorded against the package and gone when it is disabled. A face of the
    /// same name defined before is replaced while this one stands.
    pub fn define_face(&mut self, spec: FaceSpec) -> Result<(), WireError> {
        check_name(&spec.name)?;
        let owner = self.packages.recording();
        self.faces
            .specs
            .retain(|(o, s)| !(s.name == spec.name && *o == owner));
        self.faces.specs.push((owner, spec));
        self.faces.generation += 1;
        Ok(())
    }

    /// Define face `spec` for the Lisp (protocol 18's `define-face`, `defface`), for the
    /// Lisp package `package` (its source, as the runtime names it) if one defines it: it
    /// goes when the Lisp forgets its definitions (`reload-init`), and is not in force while
    /// that package is disabled (R69).
    pub fn lisp_define_face(
        &mut self,
        spec: FaceSpec,
        package: Option<String>,
    ) -> Result<(), WireError> {
        check_name(&spec.name)?;
        // See spec/engine/faces-themes#R68.
        // Bounded here, whatever the runtime checked.
        if spec.name.len() > FACE_NAME_MAX {
            return Err(WireError::new(
                BAD_INPUT,
                format!("a face's name is at most {FACE_NAME_MAX} bytes"),
            ));
        }
        if spec.doc.len() > FACE_DOC_MAX {
            return Err(WireError::new(
                BAD_INPUT,
                format!(
                    "{}: a face's doc is at most {FACE_DOC_MAX} bytes",
                    spec.name
                ),
            ));
        }
        if let Some(inherit) = &spec.inherit {
            check_name(inherit)?;
        }
        let known = self.faces.lisp.iter().any(|(_, s)| s.name == spec.name);
        if !known && self.faces.lisp.len() >= LISP_FACES_MAX {
            return Err(WireError::new(
                BAD_INPUT,
                format!(
                    "{}: edom keeps at most {LISP_FACES_MAX} Lisp faces",
                    spec.name
                ),
            ));
        }
        self.faces.lisp.retain(|(_, s)| s.name != spec.name);
        self.faces.lisp.push((package, spec));
        self.faces.generation += 1;
        Ok(())
    }

    /// Whether the guarded package `principal` may define `spec` (R65, R66): not a name edom
    /// or a native package has in force, nor one another Lisp package or the owner defined,
    /// and its text readable on its background in every built-in theme as it resolves there,
    /// inheritance and theme colours by name included. `package` is the source the face is
    /// recorded against ([`Editor::lisp_define_face`]).
    pub fn guarded_face_problem(
        &self,
        principal: &str,
        package: Option<&str>,
        spec: &FaceSpec,
    ) -> Result<(), WireError> {
        let name = &spec.name;
        let refuse = |why: String| {
            Err(WireError::new(
                crate::grants::NOT_GRANTED,
                format!("{principal} may not define face {name}: {why}"),
            ))
        };
        if let Some((owner, _)) = self.faces.specs.iter().find(|(_, s)| &s.name == name) {
            return refuse(match owner {
                None => "edom defines it".to_owned(),
                Some(owner) => format!("the package {owner} defines it"),
            });
        }
        if let Some((owner, _)) = self
            .faces
            .lisp
            .iter()
            .find(|(owner, s)| &s.name == name && owner.as_deref() != package)
        {
            return refuse(match owner {
                None => "the owner defines it".to_owned(),
                Some(owner) => format!("the package {owner} defines it"),
            });
        }
        let mut specs = self.faces.all(&self.hidden_lisp_faces());
        specs.retain(|s| &s.name != name);
        specs.push(spec.clone());
        let by_name: HashMap<&str, &FaceSpec> =
            specs.iter().map(|s| (s.name.as_str(), s)).collect();
        for theme in crate::theme::builtin_themes() {
            let face = resolve_one(name, &by_name, theme, false, 0);
            let fg = face.foreground.unwrap_or(theme.palette.foreground);
            let bg = face.background.unwrap_or(theme.palette.background);
            if contrast(fg, bg) < 3.0 {
                return refuse(format!(
                    "its text is too close to its background in the theme {}",
                    theme.name
                ));
            }
        }
        Ok(())
    }

    // See spec/engine/faces-themes#R69.
    /// The indices of the Lisp faces whose package is disabled: left out of the table.
    /// Kept by the definitions' generation, which enabling or disabling a Lisp package
    /// bumps ([`Editor::lisp_packages_changed`]): when nothing changed it costs nothing
    /// that grows with the faces or the packages (spec/engine/faces-themes.md#R85).
    fn hidden_lisp_faces(&self) -> Vec<usize> {
        let mut cached = self
            .faces
            .hidden
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((generation, hidden)) = cached.as_ref() {
            if *generation == self.faces.generation {
                return hidden.clone();
            }
        }
        let hidden: Vec<usize> = self
            .faces
            .lisp
            .iter()
            .enumerate()
            .filter(|(_, (package, _))| {
                package
                    .as_deref()
                    .is_some_and(|source| self.disabled_lisp_package_of(source).is_some())
            })
            .map(|(i, _)| i)
            .collect();
        *cached = Some((self.faces.generation, hidden.clone()));
        hidden
    }

    /// A Lisp package was enabled, disabled, declared or forgotten: which Lisp faces are
    /// hidden may have changed, so the definitions' generation moves, and the face table
    /// (and the frame's fingerprint, spec/engine/rendering.md#R87) with it.
    pub(crate) fn lisp_packages_changed(&mut self) {
        self.faces.generation += 1;
    }

    /// The Lisp package that defined face `name`, if a Lisp one did (its source).
    pub fn lisp_face_package(&self, name: &str) -> Option<String> {
        self.faces
            .lisp
            .iter()
            .find(|(_, s)| s.name == name)
            .and_then(|(package, _)| package.clone())
    }

    /// `reload-init`: the old runtime's faces go with it.
    pub(crate) fn forget_lisp_faces(&mut self) {
        self.faces.lisp.clear();
        self.faces.generation += 1;
    }

    /// Every face's definition in force, in the order defined: the core's, the
    /// packages', then the Lisp's.
    pub fn face_specs(&self) -> Vec<FaceSpec> {
        self.faces.all(&self.hidden_lisp_faces())
    }

    /// A number that changes whenever a face's definition does (a `define-face`, a
    /// package's faces): what the renderer's fingerprint hashes rather than the table
    /// (spec/engine/rendering.md#R87).
    pub fn face_generation(&self) -> u64 {
        self.faces.generation
    }

    /// Every face as the current theme draws it, after inheritance. Kept until the theme,
    /// the italic of constructs or a definition changes: a frame asks for it each time.
    pub fn face_table(&self) -> Arc<FaceTable> {
        let key = FaceKey {
            theme: self.theme(),
            italic_constructs: self.italic_constructs(),
            generation: self.faces.generation,
            hidden: self.hidden_lisp_faces(),
        };
        let mut cache = self
            .faces
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((known, table)) = cache.as_ref() {
            if known.same(&key) {
                return table.clone();
            }
        }
        let table = Arc::new(FaceTable::resolve(
            &self.faces.all(&key.hidden),
            &key.theme,
            key.italic_constructs,
        ));
        *cache = Some((key, table.clone()));
        table
    }

    /// Every face, as the current theme draws it, in the order defined: the core's, the
    /// packages', then the Lisp's. A name defined twice is listed once, as it is drawn.
    pub fn faces(&self) -> Vec<FaceInfo> {
        let table = self.face_table();
        let mut owners: Vec<(Option<&'static str>, &FaceSpec)> =
            self.faces.specs.iter().map(|(o, s)| (*o, s)).collect();
        let hidden = self.hidden_lisp_faces();
        owners.extend(
            self.faces
                .lisp
                .iter()
                .enumerate()
                .filter(|(i, _)| !hidden.contains(i))
                .map(|(_, (_, s))| (None, s)),
        );
        let mut out: Vec<FaceInfo> = Vec::new();
        for (package, spec) in owners {
            let drawn = table.get(&spec.name).copied().unwrap_or_default();
            let info = FaceInfo {
                name: spec.name.clone(),
                doc: spec.doc.clone(),
                color: drawn.foreground,
                background: drawn.background,
                italic: drawn.italic,
                bold: drawn.bold,
                package,
            };
            match out.iter_mut().find(|f| f.name == info.name) {
                Some(earlier) => *earlier = info,
                None => out.push(info),
            }
        }
        out
    }

    /// The face named `name`, if there is one.
    pub fn face(&self, name: &str) -> Option<FaceInfo> {
        self.faces().into_iter().find(|f| f.name == name)
    }

    /// What `describe-face` says of the face `name`.
    pub fn describe_face_page(&self, name: &str) -> Option<HelpText> {
        let face = self.face(name)?;
        let mut page = HelpText::new();
        page.line(&format!("Face: {}", face.name));
        page.line("");
        page.line(&face.doc);
        page.line("");
        if let Some(package) = face.package {
            page.line(&format!("Defined by the package {package}."));
        } else if let Some(package) = self.lisp_face_package(name) {
            page.line(&format!("Defined by the Lisp package {package}."));
        }
        page.line(&format!(
            "In the theme {}: {}.",
            self.theme().name,
            face.colors()
        ));
        Some(page)
    }

    /// Write the faces into `*Faces*`, each line its name, a sample drawn in it and its
    /// colours, and show it.
    pub fn list_faces_display(&mut self) -> Result<(), WireError> {
        let faces = self.faces();
        let width = faces.iter().map(|f| f.name.len()).max().unwrap_or(0);
        let mut text = String::new();
        let mut samples: Vec<(usize, usize, String)> = Vec::new();
        for face in &faces {
            text.push_str(&format!("{:<width$}  ", face.name));
            let start = text.chars().count();
            text.push_str(SAMPLE);
            samples.push((start, start + SAMPLE.chars().count(), face.name.clone()));
            text.push_str(&format!("  {}\n", face.colors()));
        }
        let buffer = match self.find_buffer(FACES_BUFFER) {
            Some(id) => id,
            None => {
                let id = self.create_text_node(self.current_workspace(), FACES_BUFFER, "")?;
                self.set_buffer_read_only(id, true)?;
                self.give_major_mode(id, crate::major_mode::HELP_MODE);
                id
            }
        };
        self.replace_buffer_text(buffer, &text, 0);
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            for (start, end, name) in samples {
                leaf.set_prop_raw(start, end, "face", &Value::Str(name));
            }
        }
        self.note_buffer_text(buffer);
        self.switch_to_buffer(buffer)
    }

    /// Ask for a face, then run `command` with it.
    fn read_face(&mut self, question: &str, command: &str) -> Result<(), WireError> {
        let candidates = self
            .faces()
            .into_iter()
            .map(|f| crate::minibuffer::Candidate::new(f.name))
            .collect();
        self.prompt(
            Prompt::new(question, PromptAction::Command(command.to_owned()))
                .candidates(candidates)
                .category(Category::Faces)
                .require_match(true)
                .keep_order(),
        )
    }
}

/// The face named in a command's argument, if one was given.
fn face_arg(ed: &Editor, args: &[Value], command: &str) -> Result<Option<String>, WireError> {
    match args.first() {
        None => Ok(None),
        Some(Value::Str(name)) if ed.face(name).is_some() => Ok(Some(name.clone())),
        Some(Value::Str(name)) => Err(WireError::new(BAD_INPUT, format!("No face {name}"))),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{command} takes a face's name, not {other:?}"),
        )),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "describe-face",
            Effect::Pure,
            "Read a face's name in the minibuffer and say in *Help* what it is for and how the \
             current theme draws it. Given a name as an argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| match face_arg(ed, &inv.args, "describe-face")? {
            Some(name) => {
                let page = ed.describe_face_page(&name).expect("checked");
                ed.show_help(page)
            }
            None => ed.read_face("Describe face: ", "describe-face"),
        }),
    );
    ed.define_command(
        Command::new(
            "list-faces-display",
            Effect::Local,
            "List every face in *Faces*: its name, a sample of text drawn in it and the \
             current theme's colours for it.",
            here!(),
        )
        .run(|ed, _| ed.list_faces_display()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light() -> Arc<ThemeSpec> {
        crate::theme::builtin_theme("edom-light").expect("built in")
    }

    // spec: core/text#R37, engine/faces-themes#R9
    // spec: engine/faces-themes#R70
    #[test]
    fn inheritance_takes_what_a_face_does_not_set() {
        let specs = vec![
            FaceSpec::new("keyword", "k"),
            FaceSpec::new("mine", "m").inherit("keyword").bold(true),
            FaceSpec::new("loop-a", "a").inherit("loop-b"),
            FaceSpec::new("loop-b", "b").inherit("loop-a"),
        ];
        let theme = light();
        let table = FaceTable::resolve(&specs, &theme, false);
        let keyword = theme.face(Face::Keyword).color;
        let mine = table.get("mine").unwrap();
        assert_eq!(mine.foreground, Some(keyword));
        assert!(mine.bold);
        // A cycle ends; nothing is set.
        assert_eq!(table.get("loop-a").unwrap().foreground, None);
    }

    // spec: core/text#R38, engine/faces-themes#R10, engine/faces-themes#R11
    #[test]
    // spec: core/text#R59
    fn colours_are_the_themes_and_tints_keep_text_readable() {
        let theme = light();
        let specs = vec![
            FaceSpec::new("err", "e").foreground(FaceColor::theme("error")),
            FaceSpec::new("fixed", "f").foreground(FaceColor::Fixed {
                light: 0x11_2233,
                dark: 0x44_5566,
            }),
            FaceSpec::new("under", "u").background(FaceColor::Tint {
                light: 0xFF_F3A0,
                dark: 0x6B_5A00,
            }),
            FaceSpec::new("nope", "n").foreground(FaceColor::theme("no-such-colour")),
        ];
        let table = FaceTable::resolve(&specs, &theme, false);
        assert_eq!(
            table.get("err").unwrap().foreground,
            Some(theme.palette.error)
        );
        assert_eq!(table.get("fixed").unwrap().foreground, Some(0x11_2233));
        let under = table.get("under").unwrap().background.unwrap();
        assert!(contrast(theme.palette.foreground, under) >= TINT_CONTRAST);
        assert_eq!(table.get("nope").unwrap().foreground, None);
    }

    // spec: engine/faces-themes#R11
    #[test]
    fn a_tint_takes_as_much_hue_as_keeps_its_text_readable() {
        let (white, black) = (0xFF_FFFF, 0x00_0000);
        let mix = |k: u32| {
            let c = (0xFF * (16 - k)) / 16;
            (c << 16) | (c << 8) | c
        };
        let k = (1..=16)
            .rev()
            .find(|k| contrast(black, mix(*k)) >= TINT_CONTRAST)
            .expect("some grey keeps black text readable");
        assert!(k < 16);
        assert_eq!(tint(white, black, black), mix(k));
        assert!(contrast(black, mix(k + 1)) < TINT_CONTRAST);
        // No mix keeps white text readable on white: the background itself.
        assert_eq!(tint(white, 0xFE_FEFE, white), white);
    }

    // spec: engine/faces-themes#R65
    #[test]
    fn a_guarded_package_does_not_redefine_a_face_of_edoms_or_anothers() {
        let mut ed = Editor::new();
        ed.define_face(FaceSpec::new("agda-keyword", "a native package's"))
            .unwrap();
        ed.lisp_define_face(FaceSpec::new("theirs", "d"), Some("other.rkt".to_owned()))
            .unwrap();
        for (name, why) in [
            ("keyword", "edom defines it"),
            ("match", "edom defines it"),
            ("mode-line-error", "edom defines it"),
            ("theirs", "the package other.rkt defines it"),
        ] {
            let error = ed
                .guarded_face_problem("evil-pkg", Some("evil.rkt"), &FaceSpec::new(name, "d"))
                .unwrap_err();
            assert!(error.message.contains(why), "{name}: {error}");
        }
        assert!(ed
            .guarded_face_problem("evil-pkg", Some("evil.rkt"), &FaceSpec::new("mine", "d"))
            .is_ok());
        // Its own, again: allowed.
        ed.lisp_define_face(FaceSpec::new("mine", "d"), Some("evil.rkt".to_owned()))
            .unwrap();
        assert!(ed
            .guarded_face_problem("evil-pkg", Some("evil.rkt"), &FaceSpec::new("mine", "e"))
            .is_ok());
    }

    // spec: engine/faces-themes#R66
    #[test]
    fn a_guarded_face_by_theme_colour_or_inheritance_stays_readable() {
        let ed = Editor::new();
        let check = |spec: FaceSpec| ed.guarded_face_problem("p", Some("p.rkt"), &spec);
        for spec in [
            FaceSpec::new("hide", "d").foreground(FaceColor::theme("background")),
            FaceSpec::new("hide2", "d").background(FaceColor::theme("foreground")),
            FaceSpec::new("hide3", "d").foreground(FaceColor::Fixed {
                light: 0xFF_FFFF,
                dark: 0x00_0000,
            }),
        ] {
            let error = check(spec.clone()).unwrap_err();
            assert!(error.message.contains("too close"), "{spec:?}: {error}");
        }
        assert!(check(FaceSpec::new("fine", "d").foreground(FaceColor::theme("error"))).is_ok());
        assert!(check(FaceSpec::new("plain", "d")).is_ok());
    }

    // spec: engine/faces-themes#R1
    #[test]
    fn a_face_name_is_letters_digits_and_a_few_marks() {
        let mut ed = Editor::new();
        for bad in ["", "two words", "bang!", "é"] {
            let err = ed.define_face(FaceSpec::new(bad, "d")).unwrap_err();
            assert_eq!(err.kind, BAD_INPUT, "{bad:?}");
            assert!(ed.lisp_define_face(FaceSpec::new(bad, "d"), None).is_err());
            assert!(ed.face(bad).is_none());
        }
        for good in ["a-b_c/d.e", "X9"] {
            ed.define_face(FaceSpec::new(good, "d")).unwrap();
        }
    }

    // spec: engine/faces-themes#R3, engine/faces-themes#R5, engine/faces-themes#R12
    #[test]
    fn a_later_definition_wins_and_is_listed_where_the_first_was() {
        let mut ed = Editor::new();
        let before = ed.face_table();
        assert!(
            Arc::ptr_eq(&before, &ed.face_table()),
            "kept while nothing changes"
        );
        ed.define_face(FaceSpec::new("mine", "first").bold(true))
            .unwrap();
        ed.define_face(FaceSpec::new("other", "o")).unwrap();
        let after = ed.face_table();
        assert!(!Arc::ptr_eq(&before, &after), "a definition is a change");
        // The same owner (the core here) replaces its own.
        ed.define_face(FaceSpec::new("mine", "second").italic(true))
            .unwrap();
        let specs = ed.face_specs();
        assert_eq!(specs.iter().filter(|s| s.name == "mine").count(), 1);
        let mine = ed.face("mine").unwrap();
        assert_eq!(mine.doc, "second");
        assert!(mine.italic && !mine.bold);
        // A Lisp face of the name is the one drawn, listed at the place of the first.
        ed.lisp_define_face(FaceSpec::new("mine", "lisp's"), None)
            .unwrap();
        let names: Vec<String> = ed.faces().into_iter().map(|f| f.name).collect();
        let at = |n: &str| names.iter().position(|x| x == n).unwrap();
        assert!(at("mine") > at("other"), "{names:?}");
        assert_eq!(names.iter().filter(|n| *n == "mine").count(), 1);
        assert_eq!(ed.face("mine").unwrap().doc, "lisp's");
        assert!(!ed.face_table().get("mine").unwrap().italic);
    }

    // spec: engine/faces-themes#R68
    #[test]
    fn the_core_bounds_a_lisp_face_whatever_the_runtime_checked() {
        let mut ed = Editor::new();
        let long = "n".repeat(129);
        assert!(ed
            .lisp_define_face(FaceSpec::new(&long, "d"), None)
            .is_err());
        let doc = "d".repeat(4097);
        assert!(ed
            .lisp_define_face(FaceSpec::new("ok", &doc), None)
            .is_err());
        let mut bad = FaceSpec::new("ok", "d");
        bad.inherit = Some("not a name".into());
        assert!(ed.lisp_define_face(bad, None).is_err());
        assert!(ed.face("ok").is_none(), "nothing defined by a refusal");
        for i in 0..LISP_FACES_MAX {
            ed.lisp_define_face(FaceSpec::new(format!("f-{i}"), ""), None)
                .unwrap();
        }
        let error = ed
            .lisp_define_face(FaceSpec::new("one-more", ""), None)
            .unwrap_err();
        assert!(
            error.message.contains("at most 4096 Lisp faces"),
            "{error:?}"
        );
        // Defining one again is not a new one.
        ed.lisp_define_face(FaceSpec::new("f-0", "again"), None)
            .unwrap();
    }

    // spec: engine/faces-themes#R69
    #[test]
    fn a_disabled_lisp_packages_faces_are_not_in_force() {
        use crate::package::{LispManifest, PackageKind};
        let mut ed = Editor::new();
        ed.define_lisp_package(LispManifest {
            name: "toy".into(),
            kind: PackageKind::Lisp,
            version: "1".into(),
            summary: "Toys".into(),
            depends: Vec::new(),
            source: "toy.rkt".into(),
        })
        .unwrap();
        ed.lisp_define_face(
            FaceSpec::new("toy-face", "A toy's.").italic(true),
            Some("toy.rkt".into()),
        )
        .unwrap();
        assert!(ed.face_table().get("toy-face").is_some_and(|f| f.italic));
        let page = ed.describe_face_page("toy-face").unwrap();
        assert!(format!("{page:?}").contains("toy.rkt"), "{page:?}");
        ed.package_disable("toy").unwrap();
        assert!(ed.face("toy-face").is_none());
        assert!(!ed.face_table().get("toy-face").is_some_and(|f| f.italic));
        ed.package_enable("toy").unwrap();
        assert!(ed.face("toy-face").is_some());
    }
}
