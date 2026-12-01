//! The definitions and headings of a buffer, for `imenu`, found line by line.
//!
//! Each language is a few rules about how a line that defines something starts (`fn`, `def`,
//! `#`, `\section`, a name before ` : `), written as regular expressions over one line; what
//! a line cannot tell (inside a comment, a code block, a Nix string, a Lean namespace) is
//! carried from line to line. A definition is shown under the ones it is nested in, by
//! indentation for code and by level for headings, joined with ` / `:
//! `impl Editor / fn picker_open`, `Pickers / Preview`. The rules look at one line at a time,
//! so a definition whose name is on the next line is missed, and a line in a string that
//! looks like a definition is taken for one. See docs/design/decisions/pickers.md PICK-0011.

use std::borrow::Cow;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use ropey::Rope;

/// The languages whose definitions are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Nix,
    Agda,
    /// Markdown with Agda in its code blocks (`.lagda.md`).
    LiterateAgda,
    Lean,
    Typst,
    Latex,
    Elisp,
    Markdown,
    Org,
}

impl Language {
    /// The language of a file, by its name.
    pub fn of_path(path: &Path) -> Option<Language> {
        let name = path.file_name()?.to_str()?;
        if name.ends_with(".lagda.md") {
            return Some(Language::LiterateAgda);
        }
        Some(match path.extension()?.to_str()? {
            "rs" => Language::Rust,
            "nix" => Language::Nix,
            "agda" => Language::Agda,
            "lean" => Language::Lean,
            "typ" => Language::Typst,
            "tex" | "sty" | "cls" | "ltx" => Language::Latex,
            "el" => Language::Elisp,
            "md" | "markdown" => Language::Markdown,
            "org" => Language::Org,
            _ => return None,
        })
    }

    /// The name of the language, as a mode line shows it.
    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::Nix => "Nix",
            Language::Agda | Language::LiterateAgda => "Agda",
            Language::Lean => "Lean 4",
            Language::Typst => "Typst",
            Language::Latex => "LaTeX",
            Language::Elisp => "Emacs-Lisp",
            Language::Markdown => "Markdown",
            Language::Org => "Org",
        }
    }
}

/// One definition: the line it is on (from 0) and what is shown for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    pub line: usize,
    pub text: String,
}

/// Lines are looked at up to this many bytes.
const LINE_MAX: usize = 500;
/// Code is nested below every heading: its levels start here.
const CODE_LEVEL: usize = 100;

/// The definitions enclosing the current line, outermost first.
#[derive(Default)]
pub(crate) struct Nest {
    stack: Vec<(usize, String)>,
}

impl Nest {
    /// The text of a definition at `level` called `label`, under those it is nested in. It
    /// encloses what comes after it at a deeper level.
    pub(crate) fn place(&mut self, level: usize, label: String) -> String {
        while self.stack.last().is_some_and(|(at, _)| *at >= level) {
            self.stack.pop();
        }
        let mut text = String::new();
        for (_, outer) in &self.stack {
            text.push_str(outer);
            text.push_str(" / ");
        }
        text.push_str(&label);
        self.stack.push((level, label));
        text
    }
}

/// What the scan of one text carries from line to line.
#[derive(Default)]
struct Scan {
    nest: Nest,
    /// Inside a block comment (Agda `{- -}`, Lean `/- -/`).
    comment: bool,
    /// Inside a fenced or raw block, with the fence that ends it.
    fence: Option<String>,
    /// The fenced block is Agda (literate Agda).
    agda_fence: bool,
    /// Inside a Nix `''` string.
    nix_string: bool,
    /// Lean's open namespaces and sections; a section's name is `None` in a name.
    lean_scopes: Vec<Option<String>>,
}

/// Call `each` with every definition of `rope` in `language`, in order, until it returns
/// false.
pub(crate) fn definitions(
    rope: &Rope,
    language: Language,
    mut each: impl FnMut(Definition) -> bool,
) {
    let mut scan = Scan::default();
    for (number, slice) in rope.lines().enumerate() {
        let line: Cow<'_, str> = match slice.as_str() {
            Some(text) => Cow::Borrowed(text),
            None => Cow::Owned(slice.to_string()),
        };
        let line = cut(line.trim_end_matches(['\n', '\r']));
        let found = match language {
            Language::Rust => rust(&mut scan, line),
            Language::Nix => nix(&mut scan, line),
            Language::Agda => agda(&mut scan, line, 0),
            Language::LiterateAgda => markdown(&mut scan, line, true),
            Language::Lean => lean(&mut scan, line),
            Language::Typst => typst(&mut scan, line),
            Language::Latex => latex(&mut scan, line),
            Language::Elisp => elisp(&mut scan, line),
            Language::Markdown => markdown(&mut scan, line, false),
            Language::Org => org(&mut scan, line),
        };
        if let Some(text) = found {
            if !each(Definition { line: number, text }) {
                return;
            }
        }
    }
}

/// The first [`LINE_MAX`] bytes of `line`, at a character boundary.
fn cut(line: &str) -> &str {
    if line.len() <= LINE_MAX {
        return line;
    }
    let mut end = LINE_MAX;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

/// A rule's regular expression. The rules are written here, so one that does not compile
/// is a mistake in this file, which the tests find.
fn rule(pattern: &str) -> Regex {
    Regex::new(pattern).expect("an imenu rule compiles")
}

/// The width of the indentation of `line`, a tab counting as four.
fn indent(line: &str) -> usize {
    line.chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// `text` after the word `word`, which must be followed by whitespace or end the text, with
/// the whitespace after it removed.
fn after_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(word)?;
    if rest.is_empty() {
        return Some(rest);
    }
    rest.starts_with(char::is_whitespace)
        .then(|| rest.trim_start())
}

/// `text` without the bracketed group it starts with (`open` to the matching `close`).
fn skip_group(text: &str, open: char, close: char) -> &str {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return &text[at + c.len_utf8()..];
            }
        }
    }
    ""
}

/// The text of the braced group `text` starts with, or the rest of the line if it does not
/// close on it.
fn braced(text: &str) -> &str {
    let Some(inner) = text.strip_prefix('{') else {
        return "";
    };
    let mut depth = 1usize;
    for (at, c) in inner.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &inner[..at];
                }
            }
            _ => {}
        }
    }
    inner
}

// ----- Rust --------------------------------------------------------------------------------------

/// Visibility and qualifiers, then an item's keyword and name, an `impl`, or a
/// `macro_rules!`. `const` is a qualifier when an item keyword follows it and the keyword
/// otherwise.
static RUST_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    rule(concat!(
        r#"^(?:pub(?:\([^)]*\)\s*|\s+))?"#,
        r#"(?:(?:async|unsafe|default|const|extern(?:\s+"[^"]*")?)\s+)*"#,
        r#"(?:(?P<keyword>fn|struct|enum|union|trait|type|mod|const|static)\s+(?:mut\s+)?"#,
        r#"(?P<name>\w+)(?P<after>.*)"#,
        r#"|impl(?P<impl>[<\s].*)"#,
        r#"|macro_rules!\s*(?P<macro>\w+))"#,
    ))
});

fn rust(scan: &mut Scan, line: &str) -> Option<String> {
    let found = RUST_ITEM.captures(line.trim_start())?;
    let label = if let Some(name) = found.name("macro") {
        format!("macro_rules! {}", name.as_str())
    } else if let Some(rest) = found.name("impl") {
        let rest = rest.as_str();
        let rest = match rest.starts_with('<') {
            true => skip_group(rest, '<', '>'),
            false => rest,
        };
        let head = rest.split('{').next().unwrap_or("");
        let head = head.split(" where").next().unwrap_or("").trim();
        if head.is_empty() {
            return None;
        }
        format!("impl {head}")
    } else {
        let (keyword, name) = (&found["keyword"], &found["name"]);
        if name == "_" {
            return None;
        }
        // `union` is a keyword only before a name and a brace or generics.
        if keyword == "union" && !found["after"].trim_start().starts_with(['{', '<']) {
            return None;
        }
        format!("{keyword} {name}")
    };
    Some(scan.nest.place(indent(line), label))
}

// ----- Nix ---------------------------------------------------------------------------------------

/// The Nix words a binding cannot start with.
const NIX_KEYWORDS: [&str; 10] = [
    "let", "in", "inherit", "with", "if", "then", "else", "assert", "rec", "or",
];

/// A binding: an attribute path (names and quoted names joined by dots) and `=`, not `==`.
static NIX_BINDING: LazyLock<Regex> = LazyLock::new(|| {
    rule(concat!(
        r#"^(?:let\s+)?"#,
        r#"(?P<path>(?:"[^"]*"|[^\W\d][\w'-]*)(?:\.(?:"[^"]*"|[^\W\d][\w'-]*))*)"#,
        r#"\s*=(?:[^=]|$)"#,
    ))
});

fn nix(scan: &mut Scan, line: &str) -> Option<String> {
    let in_string = scan.nix_string;
    // An odd number of `''` opens or closes an indented string (`'''` is an escape).
    let quotes = line.replace("'''", "").matches("''").count();
    if quotes % 2 == 1 {
        scan.nix_string = !scan.nix_string;
    }
    if in_string {
        return None;
    }
    let path = &NIX_BINDING.captures(line.trim_start())?["path"];
    if NIX_KEYWORDS.contains(&path) {
        return None;
    }
    Some(scan.nest.place(indent(line), path.to_owned()))
}

// ----- Agda --------------------------------------------------------------------------------------

/// The Agda words that are not the names of definitions.
const AGDA_KEYWORDS: [&str; 26] = [
    "where",
    "with",
    "rewrite",
    "let",
    "in",
    "open",
    "import",
    "module",
    "data",
    "record",
    "field",
    "constructor",
    "private",
    "postulate",
    "abstract",
    "instance",
    "mutual",
    "variable",
    "infix",
    "infixl",
    "infixr",
    "pattern",
    "syntax",
    "using",
    "hiding",
    "renaming",
];

/// A module, data type or record and its name.
static AGDA_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| rule(r"^(?P<keyword>module|data|record)\s+(?P<name>\S+)"));
/// A type signature: one name, then ` : `.
static AGDA_SIGNATURE: LazyLock<Regex> = LazyLock::new(|| rule(r"^(?P<name>\S+)\s+:(?:\s|$)"));

/// An Agda line; `base` is added to its level (code in literate Agda nests under headings).
fn agda(scan: &mut Scan, line: &str, base: usize) -> Option<String> {
    let text = line.trim_start();
    if scan.comment {
        if text.contains("-}") {
            scan.comment = false;
        }
        return None;
    }
    if text.starts_with("{-") {
        scan.comment = !text.contains("-}");
        return None;
    }
    if text.starts_with("--") {
        return None;
    }
    let level = base + indent(line);
    if let Some(block) = AGDA_BLOCK.captures(text) {
        let label = format!("{} {}", &block["keyword"], &block["name"]);
        return Some(scan.nest.place(level, label));
    }
    let name = AGDA_SIGNATURE.captures(text)?.name("name")?.as_str();
    if AGDA_KEYWORDS.contains(&name) || name.starts_with(['(', '{', '|', '=']) {
        return None;
    }
    Some(scan.nest.place(level, name.to_owned()))
}

// ----- Lean --------------------------------------------------------------------------------------

const LEAN_MODIFIERS: [&str; 9] = [
    "private",
    "protected",
    "noncomputable",
    "partial",
    "unsafe",
    "nonrec",
    "scoped",
    "local",
    "public",
];

const LEAN_KEYWORDS: [&str; 10] = [
    "def",
    "theorem",
    "lemma",
    "abbrev",
    "instance",
    "structure",
    "class",
    "inductive",
    "axiom",
    "opaque",
];

/// Attributes (`@[simp]`, one level of brackets inside) and modifiers in any order, then a
/// keyword and what follows it.
static LEAN_DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    rule(&format!(
        r"^(?:@\[(?:[^\[\]]|\[[^\]]*\])*\]\s*|(?:{})\s+)*(?P<keyword>{})(?:\s+(?P<rest>.*))?$",
        LEAN_MODIFIERS.join("|"),
        LEAN_KEYWORDS.join("|"),
    ))
});

fn lean(scan: &mut Scan, line: &str) -> Option<String> {
    let text = line.trim_start();
    if scan.comment {
        if text.contains("-/") {
            scan.comment = false;
        }
        return None;
    }
    if text.starts_with("/-") {
        scan.comment = !text.contains("-/");
        return None;
    }
    if text.starts_with("--") {
        return None;
    }
    if let Some(rest) = after_word(text, "namespace") {
        let name = rest.split_whitespace().next().map(str::to_owned);
        scan.lean_scopes.push(name);
        return None;
    }
    if after_word(text, "section").is_some() {
        scan.lean_scopes.push(None);
        return None;
    }
    if after_word(text, "end").is_some() {
        scan.lean_scopes.pop();
        return None;
    }
    let found = LEAN_DECLARATION.captures(text)?;
    let keyword = &found["keyword"];
    let rest = found.name("rest").map_or("", |rest| rest.as_str());
    let rest = match keyword {
        "class" => after_word(rest, "inductive").unwrap_or(rest),
        _ => rest,
    };
    let name: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '(' | '{' | '[' | ':' | '⦃'))
        .collect();
    if name.is_empty() {
        // An instance without a name: what it is an instance of.
        let what = rest.split(":=").next().unwrap_or("");
        let what = what.trim().trim_start_matches(':').trim();
        return Some(format!("{keyword} {what}").trim_end().to_owned());
    }
    let mut full = String::new();
    for scope in scan.lean_scopes.iter().flatten() {
        full.push_str(scope);
        full.push('.');
    }
    full.push_str(&name);
    Some(format!("{keyword} {full}"))
}

// ----- Typst -------------------------------------------------------------------------------------

/// A heading: `=` signs, then the title.
static TYPST_HEADING: LazyLock<Regex> =
    LazyLock::new(|| rule(r"^(?P<level>=+)(?:\s+(?P<title>.*))?$"));
/// A top-level `#let` and its name.
static TYPST_LET: LazyLock<Regex> = LazyLock::new(|| rule(r"^#let\s+(?P<name>[\w-]+)"));

fn typst(scan: &mut Scan, line: &str) -> Option<String> {
    let text = line.trim_start();
    if text.starts_with("```") {
        scan.fence = match scan.fence {
            Some(_) => None,
            None => Some("```".to_owned()),
        };
        return None;
    }
    if scan.fence.is_some() {
        return None;
    }
    if let Some(heading) = TYPST_HEADING.captures(text) {
        let title = heading.name("title").map_or("", |t| t.as_str()).trim();
        if title.is_empty() {
            return None;
        }
        return Some(scan.nest.place(heading["level"].len(), title.to_owned()));
    }
    if indent(line) > 0 {
        return None;
    }
    let name = TYPST_LET.captures(text)?.name("name")?.as_str();
    Some(scan.nest.place(CODE_LEVEL, format!("let {name}")))
}

// ----- LaTeX -------------------------------------------------------------------------------------

const LATEX_SECTIONS: [(&str, usize); 7] = [
    ("part", 1),
    ("chapter", 2),
    ("section", 3),
    ("subsection", 4),
    ("subsubsection", 5),
    ("paragraph", 6),
    ("subparagraph", 7),
];

/// A sectioning command, starred or not, with or without a short title, before its title's
/// brace.
static LATEX_SECTION: LazyLock<Regex> = LazyLock::new(|| {
    let commands: Vec<&str> = LATEX_SECTIONS.iter().map(|(command, _)| *command).collect();
    rule(&format!(
        r"^\\(?P<command>{})\*?\s*(?:\[[^\]]*\]\s*)?(?P<rest>\{{.*)",
        commands.join("|")
    ))
});

fn latex(scan: &mut Scan, line: &str) -> Option<String> {
    let found = LATEX_SECTION.captures(line.trim_start())?;
    let level = LATEX_SECTIONS
        .iter()
        .find(|(command, _)| *command == &found["command"])
        .map(|(_, level)| *level)?;
    let title = braced(&found["rest"]).trim();
    if title.is_empty() {
        return None;
    }
    Some(scan.nest.place(level, title.to_owned()))
}

// ----- Emacs Lisp --------------------------------------------------------------------------------

const ELISP_DEFINERS: [&str; 19] = [
    "defun",
    "defmacro",
    "defsubst",
    "cl-defun",
    "cl-defmacro",
    "cl-defgeneric",
    "cl-defmethod",
    "cl-defstruct",
    "define-minor-mode",
    "define-globalized-minor-mode",
    "define-derived-mode",
    "defvar",
    "defvar-local",
    "defcustom",
    "defconst",
    "defface",
    "defgroup",
    "deftheme",
    "use-package",
];

/// An outline heading: three or more semicolons at the start of the line, then the title.
static ELISP_HEADING: LazyLock<Regex> =
    LazyLock::new(|| rule(r"^(?P<semicolons>;{3,})(?P<title>.*)$"));
/// A definition: `(`, a definer, and the name defined.
static ELISP_DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    rule(&format!(
        r"^\((?P<definer>{})\s+(?P<name>[^\s()]+)",
        ELISP_DEFINERS.join("|")
    ))
});

fn elisp(scan: &mut Scan, line: &str) -> Option<String> {
    // Outline headings: `;;; Heading`, `;;;; Subheading`.
    if let Some(heading) = ELISP_HEADING.captures(line) {
        let title = heading["title"].trim();
        let words = title.chars().any(char::is_alphanumeric);
        if !words || title.ends_with("ends here") {
            return None;
        }
        let level = heading["semicolons"].len() - 2;
        return Some(scan.nest.place(level, title.to_owned()));
    }
    let found = ELISP_DEFINITION.captures(line.trim_start())?;
    let label = format!("{} {}", &found["definer"], &found["name"]);
    Some(scan.nest.place(CODE_LEVEL, label))
}

// ----- Markdown and Org --------------------------------------------------------------------------

/// An ATX heading: one to six `#`, then the title, which may end in `#`s.
static MARKDOWN_HEADING: LazyLock<Regex> =
    LazyLock::new(|| rule(r"^(?P<level>#{1,6})(?:\s+(?P<title>.*?))?(?:\s+#+)?\s*$"));
/// An Org heading: stars at the start of the line, then the title.
static ORG_HEADING: LazyLock<Regex> = LazyLock::new(|| rule(r"^(?P<level>\*+)\s+(?P<title>.*)$"));

fn markdown(scan: &mut Scan, line: &str, literate: bool) -> Option<String> {
    let text = line.trim_start();
    let marker = ["```", "~~~"].into_iter().find(|m| text.starts_with(m));
    if let Some(open) = &scan.fence {
        if marker.is_some_and(|m| m == open)
            && text.trim_end().chars().all(|c| c == '`' || c == '~')
        {
            scan.fence = None;
            scan.agda_fence = false;
            return None;
        }
        if literate && scan.agda_fence {
            return agda(scan, line, CODE_LEVEL);
        }
        return None;
    }
    if let Some(marker) = marker {
        let info = text.trim_start_matches(['`', '~']).trim();
        scan.agda_fence = info.is_empty() || info.starts_with("agda");
        scan.fence = Some(marker.to_owned());
        return None;
    }
    if indent(line) > 3 {
        return None;
    }
    let heading = MARKDOWN_HEADING.captures(text)?;
    let title = heading
        .name("title")
        .map_or("", |t| t.as_str())
        .trim_end_matches('#')
        .trim();
    if title.is_empty() {
        return None;
    }
    Some(scan.nest.place(heading["level"].len(), title.to_owned()))
}

fn org(scan: &mut Scan, line: &str) -> Option<String> {
    let lower = line.trim_start().to_ascii_lowercase();
    if lower.starts_with("#+begin_") {
        scan.fence = Some(String::new());
        return None;
    }
    if lower.starts_with("#+end_") {
        scan.fence = None;
        return None;
    }
    if scan.fence.is_some() {
        return None;
    }
    let heading = ORG_HEADING.captures(line)?;
    let title = heading["title"].trim();
    if title.is_empty() {
        return None;
    }
    Some(scan.nest.place(heading["level"].len(), title.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(language: Language, text: &str) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        definitions(&Rope::from_str(text), language, |d| {
            out.push((d.line + 1, d.text));
            true
        });
        out
    }

    fn texts(language: Language, text: &str) -> Vec<String> {
        found(language, text).into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn languages_are_known_by_the_file_name() {
        for (name, language) in [
            ("a/main.rs", Some(Language::Rust)),
            ("flake.nix", Some(Language::Nix)),
            ("Cat.agda", Some(Language::Agda)),
            ("Cat.lagda.md", Some(Language::LiterateAgda)),
            ("Main.lean", Some(Language::Lean)),
            ("note.typ", Some(Language::Typst)),
            ("paper.tex", Some(Language::Latex)),
            ("init.el", Some(Language::Elisp)),
            ("README.md", Some(Language::Markdown)),
            ("todo.org", Some(Language::Org)),
            ("Makefile", None),
            ("a.txt", None),
        ] {
            assert_eq!(Language::of_path(Path::new(name)), language, "{name}");
        }
    }

    #[test]
    fn rust_items_are_found_under_what_they_are_in() {
        let text = "\
//! Docs.
use std::fmt;

pub struct Item {
    text: String,
}

impl<T: Clone> fmt::Display for Wrapper<T> where T: Copy {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let x = 1;
    }
}

pub(crate) const fn limit() -> usize { 3 }
pub(crate) const LIMIT: usize = 3;
static mut COUNT: u32 = 0;
pub unsafe extern \"C\" fn raw() {}
// fn commented() {}
macro_rules! here {
    () => {};
}
pub trait Source: Send {
    fn base_len(&self) -> usize;
}
type Chunk = Vec<u8>;
let union = 3;

#[cfg(test)]
mod tests {
    #[test]
    fn it_works() {}
}
";
        assert_eq!(
            found(Language::Rust, text),
            [
                (4, "struct Item".to_owned()),
                (8, "impl fmt::Display for Wrapper<T>".to_owned()),
                (9, "impl fmt::Display for Wrapper<T> / fn fmt".to_owned()),
                (14, "fn limit".to_owned()),
                (15, "const LIMIT".to_owned()),
                (16, "static COUNT".to_owned()),
                (17, "fn raw".to_owned()),
                (19, "macro_rules! here".to_owned()),
                (22, "trait Source".to_owned()),
                (23, "trait Source / fn base_len".to_owned()),
                (25, "type Chunk".to_owned()),
                (29, "mod tests".to_owned()),
                (31, "mod tests / fn it_works".to_owned()),
            ]
        );
    }

    #[test]
    fn nix_bindings_nest_and_strings_are_skipped() {
        let text = "\
{ pkgs, ... }:
let
  name = \"edom\";
in {
  # a comment
  packages.default = pkgs.stdenv.mkDerivation {
    pname = name;
    buildPhase = ''
      FOO=bar make
    '';
    \"odd name\" = 1;
  };
  checks = x == y;
}
";
        assert_eq!(
            texts(Language::Nix, text),
            [
                "name",
                "packages.default",
                "packages.default / pname",
                "packages.default / buildPhase",
                "packages.default / \"odd name\"",
                "checks",
            ]
        );
    }

    #[test]
    fn agda_signatures_and_blocks() {
        let text = "\
module Cat where

open import Level
{- a comment
foo : Bar
-}
data ℕ : Set where
  zero : ℕ
  suc  : ℕ → ℕ

record Category : Set₁ where
  field
    Ob : Set
-- not : this
_+_ : ℕ → ℕ → ℕ
zero + n = n
";
        assert_eq!(
            texts(Language::Agda, text),
            [
                "module Cat",
                "data ℕ",
                "data ℕ / zero",
                "data ℕ / suc",
                "record Category",
                "record Category / Ob",
                "_+_",
            ]
        );
    }

    #[test]
    fn literate_agda_has_headings_and_the_code_under_them() {
        let text = "\
# Categories

```agda
module Cat where
id : A → A
```

```text
x : not agda
```

## Functors
";
        assert_eq!(
            texts(Language::LiterateAgda, text),
            [
                "Categories",
                "Categories / module Cat",
                "Categories / id",
                "Categories / Functors",
            ]
        );
    }

    #[test]
    fn lean_definitions_take_their_namespace() {
        let text = "\
/- A module
def hidden := 1
-/
namespace Foo
@[simp] private theorem bar_eq : bar = 1 := rfl
noncomputable def bar : Nat := 1
section
instance : Inhabited Foo := ⟨⟩
end
end Foo
structure Point where
class inductive Tag
";
        assert_eq!(
            texts(Language::Lean, text),
            [
                "theorem Foo.bar_eq",
                "def Foo.bar",
                "instance Inhabited Foo",
                "structure Point",
                "class Tag",
            ]
        );
    }

    #[test]
    fn typst_latex_elisp_markdown_and_org() {
        let typst = "\
#let thm(body) = body
= Intro
== Later on grammars
```
= not a heading
```
  #let inner = 1
=no heading
";
        assert_eq!(
            texts(Language::Typst, typst),
            ["let thm", "Intro", "Intro / Later on grammars"]
        );

        let latex = "\
\\documentclass{article}
\\section{Intro}
\\subsection*[short]{The {long} title}
% \\section{commented}
\\section{Proofs}
";
        assert_eq!(
            texts(Language::Latex, latex),
            ["Intro", "Intro / The {long} title", "Proofs"]
        );

        let elisp = "\
;;; init.el --- My config -*- lexical-binding: t; -*-
;;; ============================================================
;;; Vertico - Fast vertical completion
;;; ============================================================
(use-package vertico
  :config
  (defun my/next () (interactive)))
(defvar my-var 1)
;;; init.el ends here
";
        assert_eq!(
            texts(Language::Elisp, elisp),
            [
                "init.el --- My config -*- lexical-binding: t; -*-",
                "Vertico - Fast vertical completion",
                "Vertico - Fast vertical completion / use-package vertico",
                "Vertico - Fast vertical completion / defun my/next",
                "Vertico - Fast vertical completion / defvar my-var",
            ]
        );

        let markdown = "\
# Title #
Text
## Part
```sh
# not a heading
```
    # indented code
### Deep
# Next
";
        assert_eq!(
            texts(Language::Markdown, markdown),
            ["Title", "Title / Part", "Title / Part / Deep", "Next"]
        );

        let org = "\
* TODO Plan
** Step
#+begin_src
* not a heading
#+end_src
*bold* text
* Done
";
        assert_eq!(
            texts(Language::Org, org),
            ["TODO Plan", "TODO Plan / Step", "Done"]
        );
    }

    #[test]
    fn qualifiers_and_attributes_come_in_any_order() {
        assert_eq!(
            texts(
                Language::Rust,
                "pub unsafe impl Send for Raw {}\npub(crate)fn tight() {}\nconst _: () = ();\n"
            ),
            ["impl Send for Raw", "fn tight"]
        );
        assert_eq!(
            texts(
                Language::Lean,
                "private @[simp, aesop [x]] def a := 1\ndefinitely : x\n"
            ),
            ["def a"]
        );
        assert_eq!(
            texts(Language::Elisp, "(defvar-local my-mode nil)\n(defunct x)\n"),
            ["defvar-local my-mode"]
        );
    }

    #[test]
    fn a_long_line_is_cut_at_a_character_boundary() {
        let text = format!("fn {}() {{}}\n", "é".repeat(400));
        let found = texts(Language::Rust, &text);
        assert_eq!(found.len(), 1);
        assert!(found[0].len() <= LINE_MAX);
    }
}
