//! Themes as data (decision 0033): a theme is a small s-expression file with a name, light
//! or dark, a palette, the syntax faces, the sixteen terminal colours, a few drawing
//! choices the leaf painter makes (a glow round the cursor, how misspelled words are
//! underlined) and a stylesheet over the window's elements (`engine/src/ui.css`).
//!
//! ```text
//! ; A comment runs to the end of the line.
//! (theme "harbour"
//!   (kind dark)
//!   (doc "One line on what it is for.")
//!   (colors (background "#101820") (foreground "#e0e6ea") (cursor "#5fc7d0") ...)
//!   (faces (keyword "#8fb8ff" italic) (comment "#8a99a3") (heading "#f0c674" bold) ...)
//!   (terminal "#101820" "#ff8080" ...)          ; sixteen colours, or none
//!   (cursor-glow #t)
//!   (spell-underline wave)                       ; wave, line or dots
//!   (css "modeline { border-top: var(--gap) solid var(--cursor); }"))
//! ```
//!
//! Only `background`, `foreground` and `cursor` are required; every other colour is made
//! from them as the first themes made theirs ([`ThemeSpec::parse`]). A file that does not
//! read is refused with a message saying where and why; one that reads but has text under
//! WCAG AA's 4.5:1 is loaded, and [`ThemeSpec::contrast_problems`] says which.

use std::path::PathBuf;

use edom_protocol::Sexp;
use edom_syntax::Face;

use super::Appearance;

/// How many syntax faces a theme gives.
pub const FACES: usize = Face::ALL.len();

/// How a syntax face is drawn: its colour, and whether in the family's italic or bold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FaceStyle {
    pub color: u32,
    pub italic: bool,
    pub bold: bool,
}

impl FaceStyle {
    pub const fn plain(color: u32) -> FaceStyle {
        FaceStyle {
            color,
            italic: false,
            bold: false,
        }
    }
}

/// How misspelled words are underlined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Underline {
    #[default]
    Wave,
    Line,
    Dots,
}

impl Underline {
    fn parse(name: &str) -> Option<Underline> {
        match name {
            "wave" => Some(Underline::Wave),
            "line" => Some(Underline::Line),
            "dots" => Some(Underline::Dots),
            _ => None,
        }
    }
}

macro_rules! palette {
    ($( $field:ident = $name:literal, $doc:literal; )*) => {
        /// Every colour of a theme but the syntax faces' and the terminal's, as `0xRRGGBB`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct Palette {
            $( #[doc = $doc] pub $field: u32, )*
        }

        /// The colours a file names; the rest are made from them.
        #[derive(Debug, Clone, Copy, Default)]
        struct Draft {
            $( $field: Option<u32>, )*
        }

        /// The names of the colours in a theme file, in the order of [`Palette`].
        pub const COLOR_NAMES: &[&str] = &[$( $name ),*];

        impl Draft {
            fn slot(&mut self, name: &str) -> Option<&mut Option<u32>> {
                match name {
                    $( $name => Some(&mut self.$field), )*
                    _ => None,
                }
            }
        }

        impl Palette {
            /// The colour named `name` in a theme file.
            pub fn get(&self, name: &str) -> Option<u32> {
                match name {
                    $( $name => Some(self.$field), )*
                    _ => None,
                }
            }
        }
    };
}

palette! {
    background = "background", "Behind buffer text.";
    foreground = "foreground", "Buffer text.";
    cursor = "cursor", "The block cursor, the evil state's block in normal state, the progress line.";
    cursor_text = "cursor-text", "The character under a block cursor.";
    selection = "selection", "Behind the visual selection and the region.";
    echo_background = "echo-background", "The echo area, the minibuffer and the which-key panel.";
    echo_foreground = "echo-foreground", "Text in the echo area.";
    mode_line_background = "mode-line-background", "The selected window's mode line.";
    mode_line_foreground = "mode-line-foreground", "Text on the selected window's mode line.";
    mode_line_inactive = "mode-line-inactive", "The mode line of a window that is not selected.";
    mode_line_inactive_foreground = "mode-line-inactive-foreground", "Text on that mode line.";
    dim = "dim", "Text that recedes in the echo area and on inactive mode lines.";
    mode_line_dim = "mode-line-dim", "Text that recedes on the selected window's mode line.";
    popup_background = "popup-background", "The completion popup at point.";
    accent_tint = "accent-tint", "Behind the workspace's name on the mode line.";
    accent_text = "accent-text", "The workspace's name.";
    state_text = "state-text", "Text on the evil state's blocks and the mode line's loud pills.";
    insert_state = "insert-state", "The evil state's block in insert state.";
    visual_state = "visual-state", "The block in visual state; the dot of unsaved changes.";
    amber = "amber", "The count of warnings on the mode line.";
    error = "error", "The count of errors on the mode line; envrc's part when direnv failed.";
    success = "success", "envrc's part on the mode line when its environment is loaded.";
    warning = "warning", "\"not secure\" on a page's mode line.";
    link = "link", "Links in pages without a stylesheet of their own.";
    diff_added = "diff-added", "Added lines in diffs.";
    diff_removed = "diff-removed", "Removed lines in diffs.";
    diff_changed = "diff-changed", "Hunk headings and hashes in version control buffers.";
    heading = "heading", "Section headings in version control buffers.";
    bookmark = "bookmark", "Bookmarks and branches in version control buffers.";
    spell = "spell", "The underline of misspelled words.";
    info = "info", "The underline of informational diagnostics.";
    match_background = "match", "Behind search matches.";
    margin = "margin", "visual-fill-column's margins beside the text.";
    line_number = "line-number", "Line numbers left of the text (display-line-numbers-mode), at 3:1 or more.";
    line_number_current = "line-number-current-line", "The current line's number, at 4.5:1 or more.";
    divider = "divider", "The line between windows side by side.";
    border = "border", "The edge of the completion popup.";
    key = "key", "Keys in the which-key panel, on the echo area's background.";
}

/// A theme, read and completed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThemeSpec {
    /// Its name: `[a-z][a-z0-9-]*`.
    pub name: String,
    pub kind: Appearance,
    /// One line on what it is for.
    pub doc: String,
    pub palette: Palette,
    /// Indexed by [`Face::index`].
    pub faces: [FaceStyle; FACES],
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    pub terminal: [u32; 16],
    /// A soft glow round the block cursor.
    pub cursor_glow: bool,
    pub spell_underline: Underline,
    /// Rules over the window's elements, after the built-in sheet.
    pub css: String,
    /// The file it was read from; `None` for a built-in theme.
    pub path: Option<PathBuf>,
}

/// The syntax faces of `edom-light` (decision 0019): darker than their usual hues, so that
/// each keeps 4.5:1 against white.
const LIGHT_FACES: [u32; 12] = [
    0x7A_3BA8, 0x2F_7A33, 0x67_707A, 0x0B_6E7E, 0x25_56B0, 0x9E_4A00, 0x9E_4A00, 0x4A_4F59,
    0x4A_4F59, 0xA3_246B, 0x80_6200, 0x1F_4FA0,
];

/// The syntax faces of `edom-dark`: light, calm hues on a rose-tinted black.
const DARK_FACES: [u32; 12] = [
    0xF4_94B4, 0xA6_D99E, 0xA0_8C93, 0x7D_D3CA, 0xEB_B27E, 0xD8_A8F2, 0xD8_A8F2, 0xCD_B8BE,
    0xCD_B8BE, 0xFF_9E8C, 0xE3_CB74, 0xF7_A8C4,
];

/// The terminal colours of a light theme that names none: chosen to be read on white.
pub const LIGHT_TERMINAL: [u32; 16] = [
    0x20_2020, 0xB3_261E, 0x2E_7D32, 0x8D_6E00, 0x2F_5FC4, 0x9C_3FAF, 0x00_798A, 0xB8_B8B8,
    0x6E_6E6E, 0xD7_372F, 0x2E_8533, 0x96_6E00, 0x2A_6FE6, 0xAD_4BC0, 0x1C_8092, 0xD8_D8D8,
];

/// The terminal colours of a dark theme that names none.
pub const DARK_TERMINAL: [u32; 16] = [
    0x2E_2328, 0xF0_7A84, 0x93_D18E, 0xE3_CB74, 0x86_B6F5, 0xDD_A0EE, 0x6F_CAD2, 0xCD_BEC2,
    0x7E_6E74, 0xFF_96A0, 0xAE_E6A8, 0xF2_DC8E, 0xA3_C9FF, 0xEA_B8F6, 0x8E_DFE5, 0xF5_EAEC,
];

/// The colour half way between two colours.
pub fn blend(a: u32, b: u32) -> u32 {
    let channel = |shift: u32| (((a >> shift) & 0xFF) + ((b >> shift) & 0xFF)) / 2;
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Whether `rgb` is dark: its luma is under one half.
pub fn is_dark(rgb: u32) -> bool {
    let channel = |shift: u32| (rgb >> shift) & 0xFF;
    (299 * channel(16) + 587 * channel(8) + 114 * channel(0)) / 1000 < 128
}

/// Relative luminance of `0xRRGGBB`, as WCAG 2 defines it.
pub fn luminance(rgb: u32) -> f64 {
    let lin = |c: u32| {
        let c = f64::from(c & 0xFF) / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb >> 16) + 0.7152 * lin(rgb >> 8) + 0.0722 * lin(rgb)
}

/// WCAG 2's contrast ratio of two colours, from 1 to 21.
pub fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Text that recedes on `background`, from `foreground`: half way between them on a light
/// theme, three quarters of the way to the text on a dark one, where half way falls under
/// 4.5:1.
pub fn dim_on(dark: bool, foreground: u32, background: u32) -> u32 {
    if dark {
        blend(foreground, blend(foreground, background))
    } else {
        blend(foreground, background)
    }
}

/// The colour nearest `background` on the way to `foreground`, in 32nds, with `target`
/// contrast on `background` or more: text meant to recede as far as it can and still be
/// read. `foreground` if nothing short of it has.
pub fn quiet_on(background: u32, foreground: u32, target: f64) -> u32 {
    let mix = |t: u32| {
        let channel = |shift: u32| {
            let (b, f) = ((background >> shift) & 0xFF, (foreground >> shift) & 0xFF);
            (b * (32 - t) + f * t) / 32
        };
        (channel(16) << 16) | (channel(8) << 8) | channel(0)
    };
    (1..=32)
        .map(mix)
        .find(|c| contrast(*c, background) >= target)
        .unwrap_or(foreground)
}

/// What line numbers that recede are made at when a theme names no `line-number`: above
/// the 3:1 they are checked at.
pub const LINE_NUMBER_CONTRAST: f64 = 3.5;

/// What a theme file is refused for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeError(pub String);

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn bad(message: impl Into<String>) -> ThemeError {
    ThemeError(message.into())
}

// See spec/engine/faces-themes#R74.
/// `text` with its `;` comments, which the wire syntax does not have, made blanks: as many
/// spaces as the comment's bytes, so that a byte offset into what is parsed is one into
/// the file. A `;` in a string stays.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped, mut comment) = (false, false, false);
    for c in text.chars() {
        if comment {
            if c == '\n' {
                comment = false;
                out.push(c);
            } else {
                out.extend(std::iter::repeat_n(' ', c.len_utf8()));
            }
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        } else if c == ';' {
            comment = true;
            out.push(' ');
            continue;
        }
        out.push(c);
    }
    out
}

/// The names `theme` and `load-theme` give their own meaning (R75).
const RESERVED_NAMES: [&str; 3] = ["auto", "light", "dark"];

/// `#rrggbb` as `0xRRGGBB`.
pub fn parse_color(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

/// Whether `name` can name a theme: `[a-z][a-z0-9-]*`, at most 40 characters.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 40
        && matches!(chars.next(), Some('a'..='z'))
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-'))
}

impl ThemeSpec {
    /// Read a theme file. Colours a file leaves out are made from the ones it names, the
    /// way `edom-light` and `edom-dark` make theirs.
    pub fn parse(text: &str) -> Result<ThemeSpec, ThemeError> {
        let stripped = strip_comments(text);
        // The offset is in the file as read: its leading blanks are counted (R74).
        let lead = stripped.len() - stripped.trim_start().len();
        let sexp = Sexp::parse(stripped.trim())
            .map_err(|e| bad(format!("at byte {}: {}", e.offset + lead, e.message)))?;
        let items = sexp
            .as_list()
            .ok_or_else(|| bad("a theme is a list: (theme \"name\" ...)"))?;
        if items.first().and_then(Sexp::as_sym) != Some("theme") {
            return Err(bad("a theme file starts with (theme \"name\" ...)"));
        }
        let name = items
            .get(1)
            .and_then(Sexp::as_str)
            .ok_or_else(|| bad("the theme has no name: (theme \"name\" ...)"))?;
        if !valid_name(name) {
            return Err(bad(format!(
                "\"{name}\" is not a theme name: lower-case letters, digits and -"
            )));
        }
        // See spec/engine/faces-themes#R75.
        if RESERVED_NAMES.contains(&name) {
            return Err(bad(format!(
                "\"{name}\" is reserved: auto, light and dark name the theme chosen by the \
                 system's appearance"
            )));
        }
        let mut kind = None;
        let mut doc = String::new();
        let mut draft = Draft::default();
        let mut faces: [Option<FaceStyle>; FACES] = [None; FACES];
        let mut terminal = None;
        let mut cursor_glow = false;
        let mut spell_underline = Underline::default();
        let mut css = String::new();
        for item in &items[2..] {
            let list = item
                .as_list()
                .filter(|l| !l.is_empty())
                .ok_or_else(|| bad(format!("{item} is not a (key value) entry")))?;
            let key = list[0]
                .as_sym()
                .ok_or_else(|| bad(format!("{item} does not start with a key")))?;
            let rest = &list[1..];
            let one = || -> Result<&Sexp, ThemeError> {
                match rest {
                    [value] => Ok(value),
                    _ => Err(bad(format!("{key} takes one value: {item}"))),
                }
            };
            match key {
                "kind" => {
                    kind = Some(match one()?.as_sym() {
                        Some("dark") => Appearance::Dark,
                        Some("light") => Appearance::Light,
                        _ => return Err(bad("kind is dark or light")),
                    });
                }
                "doc" => {
                    one()?
                        .as_str()
                        .ok_or_else(|| bad("doc is a string"))?
                        .clone_into(&mut doc);
                }
                "colors" => {
                    for entry in rest {
                        let (name, color) = color_entry(entry)?;
                        let slot = draft.slot(name).ok_or_else(|| {
                            bad(format!(
                                "no colour named {name}; the colours are {}",
                                COLOR_NAMES.join(", ")
                            ))
                        })?;
                        *slot = Some(color);
                    }
                }
                "faces" => {
                    for entry in rest {
                        let (face, style) = face_entry(entry)?;
                        faces[face.index()] = Some(style);
                    }
                }
                "terminal" => {
                    if rest.len() != 16 {
                        return Err(bad(format!(
                            "terminal takes sixteen colours, not {}",
                            rest.len()
                        )));
                    }
                    let mut colors = [0; 16];
                    for (slot, value) in colors.iter_mut().zip(rest) {
                        *slot = value
                            .as_str()
                            .and_then(parse_color)
                            .ok_or_else(|| bad(format!("{value} is not a colour (#rrggbb)")))?;
                    }
                    terminal = Some(colors);
                }
                "cursor-glow" => {
                    cursor_glow = one()?
                        .as_bool()
                        .ok_or_else(|| bad("cursor-glow is #t or #f"))?;
                }
                "spell-underline" => {
                    spell_underline = one()?
                        .as_sym()
                        .and_then(Underline::parse)
                        .ok_or_else(|| bad("spell-underline is wave, line or dots"))?;
                }
                "css" => {
                    let sheet = one()?.as_str().ok_or_else(|| bad("css is a string"))?;
                    if sheet.len() > 64 * 1024 {
                        return Err(bad("css is longer than 64 KiB"));
                    }
                    sheet.clone_into(&mut css);
                }
                other => {
                    return Err(bad(format!(
                        "no entry {other}; a theme has kind, doc, colors, faces, terminal, \
                         cursor-glow, spell-underline and css"
                    )))
                }
            }
        }
        let kind =
            kind.ok_or_else(|| bad("the theme says no kind: (kind dark) or (kind light)"))?;
        let palette = complete(&draft, kind)?;
        let faces = complete_faces(&faces, kind, palette.foreground);
        let terminal = terminal.unwrap_or(match kind {
            Appearance::Dark => DARK_TERMINAL,
            Appearance::Light => LIGHT_TERMINAL,
        });
        Ok(ThemeSpec {
            name: name.to_owned(),
            kind,
            doc,
            palette,
            faces,
            terminal,
            cursor_glow,
            spell_underline,
            css,
            path: None,
        })
    }

    pub fn is_dark(&self) -> bool {
        self.kind == Appearance::Dark
    }

    /// The style of a syntax face.
    pub fn face(&self, face: Face) -> FaceStyle {
        self.faces[face.index()]
    }

    /// Every colour text is drawn in on every background it is drawn on, as (what, text,
    /// background). The engine draws a few more it makes itself (Agda's backgrounds), and
    /// its own test checks those.
    pub fn text_pairs(&self) -> Vec<(String, u32, u32)> {
        let p = &self.palette;
        let dark = self.is_dark();
        let mut pairs: Vec<(String, u32, u32)> = vec![
            ("text".into(), p.foreground, p.background),
            ("text in the selection".into(), p.foreground, p.selection),
            (
                "text on a search match".into(),
                p.foreground,
                p.match_background,
            ),
            ("under the cursor".into(), p.cursor_text, p.cursor),
            ("echo area".into(), p.echo_foreground, p.echo_background),
            ("dim in the echo area".into(), p.dim, p.echo_background),
            ("which-key's keys".into(), p.key, p.echo_background),
            (
                "the selected candidate".into(),
                p.echo_foreground,
                p.selection,
            ),
            (
                "a waiting workspace".into(),
                p.visual_state,
                p.echo_background,
            ),
            ("the current workspace".into(), p.cursor_text, p.cursor),
            (
                "mode line".into(),
                p.mode_line_foreground,
                p.mode_line_background,
            ),
            (
                "dim on the mode line".into(),
                p.mode_line_dim,
                p.mode_line_background,
            ),
            (
                "inactive mode line".into(),
                p.mode_line_inactive_foreground,
                p.mode_line_inactive,
            ),
            ("workspace".into(), p.accent_text, p.accent_tint),
            ("normal state".into(), p.state_text, p.cursor),
            ("insert state".into(), p.state_text, p.insert_state),
            ("visual state".into(), p.state_text, p.visual_state),
            ("popup".into(), p.foreground, p.popup_background),
            ("popup annotation".into(), p.dim, p.popup_background),
            ("a link in a page".into(), p.link, p.background),
            ("receding text in a buffer".into(), p.dim, p.background),
            (
                "the current line's number".into(),
                p.line_number_current,
                p.background,
            ),
            ("diff-added".into(), p.diff_added, p.background),
            ("diff-removed".into(), p.diff_removed, p.background),
            ("diff-changed".into(), p.diff_changed, p.background),
            ("vc heading".into(), p.heading, p.background),
            ("vc bookmark".into(), p.bookmark, p.background),
        ];
        // An inactive mode line draws the counts of errors and warnings in its own text
        // colour; "not secure" and a running command keep theirs.
        for (name, color, inactive) in [
            ("errors", p.error, false),
            ("warnings", p.amber, false),
            ("a loaded envrc", p.success, false),
            ("not secure", p.warning, true),
            ("a running command", p.visual_state, true),
        ] {
            pairs.push((
                format!("{name} on the mode line"),
                color,
                p.mode_line_background,
            ));
            if inactive {
                pairs.push((
                    format!("{name} on an inactive mode line"),
                    color,
                    p.mode_line_inactive,
                ));
            }
        }
        for face in Face::ALL {
            let color = self.face(face).color;
            pairs.push((format!("{} face", face.name()), color, p.background));
            pairs.push((
                format!("{} face in a popup", face.name()),
                color,
                p.popup_background,
            ));
        }
        for (i, color) in self.terminal.iter().enumerate() {
            // Black is a background on a dark theme and white on a light one; the bright
            // black is for what is to recede, at 3:1 (below).
            let background = match (dark, i) {
                (true, 0) | (false, 7 | 15) | (_, 8) => continue,
                _ => p.background,
            };
            pairs.push((format!("terminal colour {i}"), *color, background));
        }
        pairs
    }

    /// The pairs of [`ThemeSpec::text_pairs`] under WCAG AA's 4.5:1, and a bright black
    /// and line numbers under 3:1 (AA for large text: what recedes on purpose), said for a
    /// person.
    pub fn contrast_problems(&self) -> Vec<String> {
        let mut problems: Vec<String> = self
            .text_pairs()
            .into_iter()
            .filter(|(_, text, under)| contrast(*text, *under) < 4.5)
            .map(|(what, text, under)| {
                format!(
                    "{what}: #{text:06x} on #{under:06x} is {:.2}:1",
                    contrast(text, under)
                )
            })
            .collect();
        let background = self.palette.background;
        for (what, color) in [
            ("terminal colour 8", self.terminal[8]),
            ("line numbers", self.palette.line_number),
        ] {
            if contrast(color, background) < 3.0 {
                problems.push(format!(
                    "{what}: #{color:06x} on #{background:06x} is {:.2}:1, under 3:1",
                    contrast(color, background)
                ));
            }
        }
        problems
    }
}

fn color_entry(entry: &Sexp) -> Result<(&str, u32), ThemeError> {
    match entry.as_list() {
        Some([name, value]) => {
            let name = name
                .as_sym()
                .ok_or_else(|| bad(format!("{entry}: a colour's name is a symbol")))?;
            let color = value
                .as_str()
                .and_then(parse_color)
                .ok_or_else(|| bad(format!("{name}: {value} is not a colour (#rrggbb)")))?;
            Ok((name, color))
        }
        _ => Err(bad(format!("{entry} is not (name \"#rrggbb\")"))),
    }
}

fn face_entry(entry: &Sexp) -> Result<(Face, FaceStyle), ThemeError> {
    let list = entry
        .as_list()
        .filter(|l| l.len() >= 2)
        .ok_or_else(|| bad(format!("{entry} is not (face \"#rrggbb\" italic bold)")))?;
    let name = list[0]
        .as_sym()
        .ok_or_else(|| bad(format!("{entry}: a face's name is a symbol")))?;
    let face = Face::ALL
        .into_iter()
        .find(|face| face.name().replace('.', "-") == name)
        .ok_or_else(|| {
            let names: Vec<String> = Face::ALL
                .iter()
                .map(|f| f.name().replace('.', "-"))
                .collect();
            bad(format!(
                "no face named {name}; the faces are {}",
                names.join(", ")
            ))
        })?;
    let color = list[1]
        .as_str()
        .and_then(parse_color)
        .ok_or_else(|| bad(format!("{name}: {} is not a colour (#rrggbb)", list[1])))?;
    let mut style = FaceStyle::plain(color);
    for flag in &list[2..] {
        match flag.as_sym() {
            Some("italic") => style.italic = true,
            Some("bold") => style.bold = true,
            _ => return Err(bad(format!("{name}: {flag} is not italic or bold"))),
        }
    }
    Ok((face, style))
}

/// The palette of `draft`, the colours it leaves out made from the ones it names.
fn complete(d: &Draft, kind: Appearance) -> Result<Palette, ThemeError> {
    let dark = kind == Appearance::Dark;
    let need =
        |c: Option<u32>, name: &str| c.ok_or_else(|| bad(format!("the theme has no {name}")));
    let background = need(d.background, "background")?;
    let foreground = need(d.foreground, "foreground")?;
    let cursor = need(d.cursor, "cursor")?;
    let pick = |c: Option<u32>, light: u32, dark_value: u32| {
        c.unwrap_or(if dark { dark_value } else { light })
    };
    let cursor_text = d.cursor_text.unwrap_or(background);
    let selection = d
        .selection
        .unwrap_or_else(|| blend(background, blend(background, cursor)));
    let echo_background = d
        .echo_background
        .unwrap_or_else(|| blend(background, blend(background, blend(background, foreground))));
    let echo_foreground = d.echo_foreground.unwrap_or(foreground);
    let mode_line_background = d
        .mode_line_background
        .unwrap_or_else(|| blend(echo_background, blend(echo_background, echo_foreground)));
    let mode_line_foreground = d.mode_line_foreground.unwrap_or(echo_foreground);
    let mode_line_inactive = d
        .mode_line_inactive
        .unwrap_or_else(|| blend(echo_background, mode_line_background));
    let dim = d
        .dim
        .unwrap_or_else(|| dim_on(dark, echo_foreground, echo_background));
    let mode_line_inactive_foreground = d.mode_line_inactive_foreground.unwrap_or(dim);
    // Three quarters of the way from the band to the text: the band is already half way
    // to the text's contrast, and half way again would fall under 3:1.
    let mode_line_dim = d.mode_line_dim.unwrap_or_else(|| {
        blend(
            mode_line_foreground,
            blend(mode_line_foreground, mode_line_background),
        )
    });
    let popup_background = d
        .popup_background
        .unwrap_or_else(|| blend(echo_background, background));
    let accent_tint = d.accent_tint.unwrap_or_else(|| {
        let base = if dark { echo_background } else { 0x00FF_FFFF };
        blend(base, blend(base, blend(base, cursor)))
    });
    let accent_text = d.accent_text.unwrap_or_else(|| {
        if dark {
            cursor
        } else {
            blend(cursor, foreground)
        }
    });
    Ok(Palette {
        background,
        foreground,
        cursor,
        cursor_text,
        selection,
        echo_background,
        echo_foreground,
        mode_line_background,
        mode_line_foreground,
        mode_line_inactive,
        mode_line_inactive_foreground,
        dim,
        mode_line_dim,
        popup_background,
        accent_tint,
        accent_text,
        state_text: d.state_text.unwrap_or(cursor_text),
        insert_state: pick(d.insert_state, 0x2F_7A33, 0xA6_D99E),
        visual_state: pick(d.visual_state, 0x9A_5B00, 0xE3_CB74),
        amber: pick(d.amber, 0x5C_3B00, 0xE3_CB74),
        error: pick(d.error, 0x8E_1414, 0xFF_B4A8),
        success: pick(d.success, 0x15_5C25, 0xA6_D99E),
        warning: pick(d.warning, 0x8E_1414, 0xFF_B4A8),
        link: pick(d.link, 0x1A_4FB0, 0x8E_C2FF),
        diff_added: pick(d.diff_added, 0x22_863A, 0x9D_D69A),
        diff_removed: pick(d.diff_removed, 0xB3_1D28, 0xF4_858F),
        diff_changed: d.diff_changed.unwrap_or(cursor),
        heading: pick(d.heading, 0x6F_42C1, 0xD9_A4F2),
        bookmark: pick(d.bookmark, 0x00_7A80, 0x6F_CAD2),
        spell: d.spell.unwrap_or(0xE0_A030),
        info: d.info.unwrap_or(0x40_90E0),
        match_background: d.match_background.unwrap_or(selection),
        margin: d.margin.unwrap_or(background),
        line_number: d
            .line_number
            .unwrap_or_else(|| quiet_on(background, foreground, LINE_NUMBER_CONTRAST)),
        line_number_current: d.line_number_current.unwrap_or(foreground),
        divider: d.divider.unwrap_or(dim),
        border: d
            .border
            .unwrap_or_else(|| blend(echo_foreground, echo_background)),
        key: d.key.unwrap_or(if dark {
            cursor
        } else {
            blend(cursor, foreground)
        }),
    })
}

/// The faces a file names, the rest as `edom-light` or `edom-dark` has them; the faces
/// newer than those two follow the face they used to be drawn as.
fn complete_faces(
    named: &[Option<FaceStyle>; FACES],
    kind: Appearance,
    foreground: u32,
) -> [FaceStyle; FACES] {
    let base = match kind {
        Appearance::Light => LIGHT_FACES,
        Appearance::Dark => DARK_FACES,
    };
    let mut faces = [FaceStyle::default(); FACES];
    for face in Face::ALL {
        let i = face.index();
        faces[i] = match named[i] {
            Some(style) => style,
            None if i < base.len() => FaceStyle::plain(base[i]),
            None => {
                let like = |other: Face| named[other.index()].unwrap_or(faces[other.index()]);
                match face {
                    Face::Builtin => like(Face::Function),
                    Face::Escape => like(Face::Constant),
                    Face::Link | Face::Raw => like(Face::String),
                    Face::Docstring => like(Face::Comment),
                    Face::Emphasis => FaceStyle {
                        italic: true,
                        ..FaceStyle::plain(foreground)
                    },
                    Face::Strong => FaceStyle {
                        bold: true,
                        ..FaceStyle::plain(foreground)
                    },
                    _ => FaceStyle::plain(foreground),
                }
            }
        };
    }
    faces
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pairs and their ratios, the same in `lisp/runtime/tests/face-guard-test.rkt`: the
    /// runtime and the core compute one formula (R67).
    pub(crate) const CONTRASTS: [(u32, u32, f64); 6] = [
        (0x000000, 0xffffff, 21.0),
        (0x0a0a0a, 0x0b0b0b, 1.005_869_036_386_093_8),
        (0x777777, 0xffffff, 4.478_089_453_577_214),
        (0x0b0b0b, 0x0a0a0a, 1.005_869_036_386_093_8),
        (0x123456, 0xfedcba, 9.786_558_997_257_74),
        (0x0a0000, 0x000a00, 1.030_121_781_656_038_8),
    ];

    // spec: engine/faces-themes#R74
    #[test]
    fn an_error_says_the_byte_of_the_file_after_comments_and_blanks() {
        let text = "  ; a comment, é\n(theme \"x\") ; another\n )";
        let error = ThemeSpec::parse(text).unwrap_err().to_string();
        let at: usize = error
            .split("at byte ")
            .nth(1)
            .and_then(|rest| rest.split(':').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{error}"));
        assert_eq!(at, text.rfind(')').unwrap(), "{error}");
    }

    // spec: engine/faces-themes#R75
    #[test]
    fn a_theme_may_not_be_named_auto_light_or_dark() {
        for name in RESERVED_NAMES {
            let text = format!(
                "(theme \"{name}\" (kind dark) (colors (background \"#101010\") \
                 (foreground \"#e0e0e0\") (cursor \"#ff8800\")))"
            );
            let error = ThemeSpec::parse(&text).unwrap_err().to_string();
            assert!(error.contains("is reserved"), "{error}");
        }
    }

    // spec: engine/faces-themes#R67
    #[test]
    fn the_contrast_is_wcag_2s_with_the_cutoff_0_04045() {
        for (a, b, ratio) in CONTRASTS {
            assert!(
                (contrast(a, b) - ratio).abs() < 1e-9,
                "#{a:06x} on #{b:06x}: {} not {ratio}",
                contrast(a, b)
            );
        }
    }

    const SMALL: &str = r##"
; Only what must be there.
(theme "tiny"
  (kind dark)
  (colors (background "#101010") (foreground "#e0e0e0") (cursor "#ff8800")))
"##;

    // spec: engine/faces-themes#R24, engine/faces-themes#R25, engine/faces-themes#R30
    #[test]
    fn a_small_file_is_completed() {
        let theme = ThemeSpec::parse(SMALL).expect("reads");
        assert_eq!(theme.name, "tiny");
        assert!(theme.is_dark());
        assert_eq!(theme.palette.cursor_text, 0x10_1010);
        assert_eq!(theme.palette.match_background, theme.palette.selection);
        assert_eq!(theme.terminal, DARK_TERMINAL);
        assert_eq!(theme.face(Face::Keyword).color, DARK_FACES[0]);
        assert!(theme.face(Face::Emphasis).italic);
        assert_eq!(theme.face(Face::Builtin), theme.face(Face::Function));
        assert!(!theme.cursor_glow);
    }

    // spec: engine/faces-themes#R23, engine/faces-themes#R30
    #[test]
    fn every_entry_is_read() {
        let text = r##"(theme "full" (kind light) (doc "a ; not a comment")
            (colors (background "#ffffff") (foreground "#000000") (cursor "#0000ff")
                    (margin "#eeeeee"))
            (faces (keyword "#123456" italic bold) (variable-builtin "#654321"))
            (terminal "#000000" "#000001" "#000002" "#000003" "#000004" "#000005" "#000006"
                      "#000007" "#000008" "#000009" "#00000a" "#00000b" "#00000c" "#00000d"
                      "#00000e" "#00000f")
            (cursor-glow #t) (spell-underline dots) (css "modeline { color: red; }"))"##;
        let theme = ThemeSpec::parse(text).expect("reads");
        assert_eq!(theme.doc, "a ; not a comment");
        assert_eq!(theme.palette.margin, 0xEE_EEEE);
        let keyword = theme.face(Face::Keyword);
        assert_eq!(
            (keyword.color, keyword.italic, keyword.bold),
            (0x12_3456, true, true)
        );
        assert_eq!(theme.face(Face::VariableBuiltin).color, 0x65_4321);
        assert_eq!(theme.terminal[15], 0x0F);
        assert!(theme.cursor_glow);
        assert_eq!(theme.spell_underline, Underline::Dots);
        assert_eq!(theme.css, "modeline { color: red; }");
    }

    // spec: engine/faces-themes#R23
    // spec: engine/faces-themes#R71
    #[test]
    fn bad_files_are_refused_with_a_reason() {
        let refused = |text: &str, says: &str| {
            let error = ThemeSpec::parse(text).expect_err(text);
            assert!(error.0.contains(says), "{text}: {error}");
        };
        refused("(theme \"x\" (kind dark)", "unterminated");
        refused("(colors)", "starts with (theme");
        refused("(theme \"Bad Name\" (kind dark))", "not a theme name");
        refused(
            "(theme \"x\" (colors (background \"#fff\")))",
            "not a colour",
        );
        refused(
            "(theme \"x\" (kind dark) (colors (backgruond \"#ffffff\")))",
            "no colour named backgruond",
        );
        refused(
            "(theme \"x\" (kind dark) (faces (keywrd \"#ffffff\")))",
            "no face named keywrd",
        );
        refused(
            "(theme \"x\" (kind dark) (faces (keyword \"#ffffff\" slanted)))",
            "not italic or bold",
        );
        refused("(theme \"x\" (kind dusk))", "kind is dark or light");
        refused("(theme \"x\" (colors (background \"#000000\")))", "no kind");
        refused(
            "(theme \"x\" (kind dark) (colors (background \"#000000\")))",
            "no foreground",
        );
        refused(
            "(theme \"x\" (kind dark) (terminal \"#000000\"))",
            "sixteen",
        );
        refused("(theme \"x\" (kind dark) (shadow 3))", "no entry shadow");
    }

    // spec: engine/faces-themes#R24, engine/faces-themes#R26
    #[test]
    fn line_numbers_are_derived_quiet_and_read_when_named() {
        let theme = ThemeSpec::parse(SMALL).expect("reads");
        let p = theme.palette;
        let quiet = contrast(p.line_number, p.background);
        assert!(
            (3.0..4.5).contains(&quiet),
            "{quiet:.2}:1 {:06x}",
            p.line_number
        );
        assert!(quiet < contrast(p.dim, p.background), "dimmer than dim");
        assert_eq!(p.line_number_current, p.foreground);
        let problems = theme.contrast_problems();
        assert!(
            !problems.iter().any(|p| p.contains("number")),
            "{problems:?}"
        );

        let text = r##"(theme "numbered" (kind light)
            (colors (background "#ffffff") (foreground "#000000") (cursor "#0000ff")
                    (line-number "#eeeeee") (line-number-current-line "#cccccc")))"##;
        let theme = ThemeSpec::parse(text).expect("reads");
        assert_eq!(theme.palette.line_number, 0xEE_EEEE);
        assert_eq!(
            theme.palette.get("line-number-current-line"),
            Some(0xCC_CCCC)
        );
        let problems = theme.contrast_problems();
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("line numbers: #eeeeee")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("the current line's number: #cccccc")),
            "{problems:?}"
        );
    }

    // spec: engine/faces-themes#R26
    #[test]
    fn low_contrast_is_found() {
        let text = r##"(theme "murky" (kind dark)
            (colors (background "#202020") (foreground "#404040") (cursor "#ff8800")))"##;
        let problems = ThemeSpec::parse(text).expect("reads").contrast_problems();
        assert!(problems
            .iter()
            .any(|p| p.starts_with("text: #404040 on #202020")));
    }

    // spec: engine/faces-themes#R26
    #[test]
    fn contrast_is_wcags() {
        assert!((contrast(0xFF_FFFF, 0) - 21.0).abs() < 1e-9);
        assert!((contrast(0x77_7777, 0xFF_FFFF) - 4.48).abs() < 0.01);
    }
}
