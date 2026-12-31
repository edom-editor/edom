//! Commentary: comment lines out and in again.
//!
//! The model is evil-commentary with its default settings, which hands the lines to Emacs'
//! `comment-or-uncomment-region`. `gc{motion}` and `gcc` toggle, `gy` copies first. What a
//! comment looks like comes from the buffer's file name, or from what was set for the buffer.
//! See EV-0014 in docs/design/decisions/evil.md.

use std::path::Path;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::evil::commands::{
    count_of, rewrite_lines, run_addon_operator, selection_span, Line, Outcome, Span, NORMAL,
    OPERATOR, VISUAL,
};
use crate::evil::{EvilState, Operator, EVIL_INSERT_LAYER};
use crate::here;
use crate::minibuffer::{Prompt, PromptAction};

/// The command that sets a buffer's comment syntax.
pub const SET_COMMENT_SYNTAX: &str = "set-comment-syntax";

/// The setting it sets, in the buffer.
pub const COMMENT_SYNTAX: &str = "comment-syntax";

/// How a line is commented out: `start` before it and, for languages without line comments,
/// `end` after it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommentSyntax {
    /// What starts a comment: `//`, `;;`, `<!--`.
    pub start: String,
    /// What ends it, or the empty string when a comment runs to the end of the line.
    pub end: String,
    /// Whether `start` is written twice when a line is commented out, as Lisp's `;` is by
    /// convention (`;; text`). One is enough to make a line a comment.
    pub doubled: bool,
}

/// File name extensions by comment syntax: `(start, end, extensions)`.
const BY_EXTENSION: &[(&str, &str, &[&str])] = &[
    (
        "//",
        "",
        &[
            // Rust, Typst (and helia's entries), the C family, JavaScript and TypeScript.
            "rs", "typ", "hel", "fx", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx", "m", "mm",
            "java", "cs", "go", "swift", "kt", "kts", "scala", "dart", "zig", "glsl", "wgsl",
            "proto", "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "jsonc", "json5",
            "scss", "less",
        ],
    ),
    (
        ";",
        "",
        &[
            // Racket, Scheme, Lisp, Emacs Lisp, Clojure.
            "rkt", "rktl", "rktd", "scrbl", "scm", "ss", "sld", "sls", "lisp", "lsp", "cl", "asd",
            "el", "clj", "cljs", "cljc", "edn", "fnl",
        ],
    ),
    (
        "#",
        "",
        &[
            // Nix, shell, Python, TOML, YAML and others.
            "nix", "sh", "bash", "zsh", "fish", "py", "pyi", "toml", "yaml", "yml", "rb", "pl",
            "pm", "r", "tcl", "conf", "cfg", "mk", "cmake", "just", "awk", "sed", "ex", "exs",
            "jl", "ps1", "tf",
        ],
    ),
    (
        "--",
        "",
        // Haskell, Agda, Lean, Lua, LambekD, AnTT and others.
        &[
            "hs", "hsc", "cabal", "agda", "lagda", "lean", "lua", "sql", "elm", "purs", "idr",
            "dhall", "lamd", "antt",
        ],
    ),
    (
        "%",
        "",
        &["tex", "sty", "cls", "ltx", "dtx", "bib", "erl", "hrl"],
    ),
    (
        "<!--",
        "-->",
        &[
            "md", "markdown", "html", "htm", "xhtml", "xml", "svg", "vue",
        ],
    ),
    ("/*", "*/", &["css"]),
    ("(*", "*)", &["ml", "mli", "v", "sml"]),
    ("\"", "", &["vim"]),
    (";", "", &["ini", "asm"]),
];

/// Files known by name: `(start, end, names)`.
const BY_NAME: &[(&str, &str, &[&str])] = &[(
    "#",
    "",
    &[
        "Makefile",
        "makefile",
        "GNUmakefile",
        "justfile",
        "Justfile",
        "Dockerfile",
        "CMakeLists.txt",
        ".gitignore",
        ".bashrc",
        ".bash_profile",
        ".zshrc",
        ".zshenv",
        ".profile",
        ".envrc",
    ],
)];

impl CommentSyntax {
    /// Comments that run to the end of the line.
    pub fn line(start: impl Into<String>) -> CommentSyntax {
        CommentSyntax {
            start: start.into(),
            end: String::new(),
            doubled: false,
        }
    }

    /// Comments that run to the end of the line and are started twice when added (`;;`).
    pub fn doubled(start: impl Into<String>) -> CommentSyntax {
        CommentSyntax {
            doubled: true,
            ..CommentSyntax::line(start)
        }
    }

    /// Comments with an end, one per line.
    pub fn block(start: impl Into<String>, end: impl Into<String>) -> CommentSyntax {
        CommentSyntax {
            start: start.into(),
            end: end.into(),
            doubled: false,
        }
    }

    /// The syntax for a file name extension (`rs`, `.rs`, `RS`).
    pub fn for_extension(extension: &str) -> Option<CommentSyntax> {
        let extension = extension.trim_start_matches('.').to_lowercase();
        BY_EXTENSION
            .iter()
            .find(|(_, _, extensions)| extensions.contains(&extension.as_str()))
            .map(|(start, end, extensions)| CommentSyntax {
                // The Lisps write two semicolons.
                doubled: extensions.contains(&"el"),
                ..CommentSyntax::block(*start, *end)
            })
    }

    /// The syntax for a file, by its name or its extension.
    pub fn for_path(path: &Path) -> Option<CommentSyntax> {
        let name = path.file_name()?.to_str()?;
        if let Some((start, end, _)) = BY_NAME.iter().find(|(_, _, names)| names.contains(&name)) {
            return Some(CommentSyntax::block(*start, *end));
        }
        CommentSyntax::for_extension(path.extension()?.to_str()?)
    }

    /// What `set-comment-syntax` makes of its argument: a file name extension from the table
    /// (`rs`), or else the comment's start and, after a blank, its end (`//`, `/* */`).
    /// `None` for an empty argument, which stands for "as the file name says".
    pub fn parse(text: &str) -> Option<CommentSyntax> {
        let mut words = text.split_whitespace();
        let first = words.next()?;
        let second = words.next();
        match second {
            Some(end) => Some(CommentSyntax::block(first, end)),
            None => {
                CommentSyntax::for_extension(first).or_else(|| Some(CommentSyntax::line(first)))
            }
        }
    }

    /// As `set-comment-syntax` takes it, so that [`CommentSyntax::parse`] gives it back: the
    /// start and the end, or a file name extension for doubled comments (`;;`).
    pub fn text(&self) -> String {
        if !self.end.is_empty() {
            return format!("{} {}", self.start, self.end);
        }
        if self.doubled {
            let extension = BY_EXTENSION.iter().find_map(|(_, _, extensions)| {
                extensions
                    .iter()
                    .find(|e| CommentSyntax::for_extension(e).as_ref() == Some(self))
            });
            if let Some(extension) = extension {
                return (*extension).to_owned();
            }
        }
        self.start.clone()
    }

    fn start_chars(&self) -> Vec<char> {
        self.start.chars().collect()
    }

    fn end_chars(&self) -> Vec<char> {
        self.end.chars().collect()
    }

    /// Whether `line` is a comment and nothing else.
    fn covers(&self, line: &Line) -> bool {
        let (start, end) = (self.start_chars(), self.end_chars());
        let indent = line.indent();
        let trimmed = line.trimmed_len();
        line.chars[indent..].starts_with(&start)
            && (end.is_empty()
                || (trimmed - indent >= start.len() + end.len()
                    && line.chars[..trimmed].ends_with(&end)))
    }

    /// Take the comment off `line`: the end and one blank before it, the start with any
    /// repetition of its last character (`;;;`, `///`) and one blank after it.
    fn uncomment(&self, line: &mut Line) {
        let (start, end) = (self.start_chars(), self.end_chars());
        if !end.is_empty() {
            let trimmed = line.trimmed_len();
            let mut from = trimmed - end.len();
            if from > 0 && line.chars[from - 1] == ' ' {
                from -= 1;
            }
            line.remove(from, trimmed);
        }
        let indent = line.indent();
        let mut to = indent + start.len();
        if end.is_empty() {
            while line.chars.get(to) == start.last() {
                to += 1;
            }
        }
        if line.chars.get(to) == Some(&' ') {
            to += 1;
        }
        line.remove(indent, to.min(line.chars.len()));
    }

    /// Comment or uncomment `lines`. If every line that is not blank is a comment, the
    /// comments are taken off. Otherwise every line that is not blank is commented out, the
    /// comments starting in one column: after the blanks all those lines start with.
    pub(crate) fn toggle(&self, lines: &mut [Line]) {
        let mut text = lines.iter().filter(|line| !line.is_blank()).peekable();
        let Some(first) = text.peek() else {
            return;
        };
        let mut common = first.indent();
        let first = first.chars.clone();
        let mut commented = true;
        for line in text {
            commented &= self.covers(line);
            let shared = line
                .chars
                .iter()
                .zip(&first)
                .take_while(|(a, b)| a == b && a.is_whitespace())
                .count();
            common = common.min(shared);
        }
        for line in lines.iter_mut().filter(|line| !line.is_blank()) {
            if commented {
                self.uncomment(line);
            } else {
                if !self.end.is_empty() {
                    line.insert(line.trimmed_len(), &format!(" {}", self.end));
                }
                let twice = if self.doubled { &self.start } else { "" };
                line.insert(common, &format!("{}{twice} ", self.start));
            }
        }
    }
}

impl Editor {
    /// How lines of `buffer` are commented out: what was set for the buffer, or else what
    /// the name of the file it visits says. `None` when neither says anything.
    pub fn comment_syntax(&self, buffer: BufferId) -> Option<CommentSyntax> {
        self.setting_str_in(COMMENT_SYNTAX, Some(buffer))
            .and_then(|text| CommentSyntax::parse(&text))
            .or_else(|| CommentSyntax::for_path(self.buffer_file(buffer)?))
            .or_else(|| match self.buffer_language(buffer)? {
                // A buffer put in a mode whatever its file's name (an edit client's prompt
                // file in Markdown): the mode's comments. Typst's `#` starts code, never a
                // comment, so filling must not take it for one (decision 0045).
                edom_syntax::Language::Typst => Some(CommentSyntax::line("//")),
                edom_syntax::Language::Markdown => Some(CommentSyntax::block("<!--", "-->")),
                _ => None,
            })
    }

    /// Set how lines of `buffer` are commented out, whatever its file name says. `None`
    /// goes back to the file name.
    /// The buffer's own value of the setting `comment-syntax`.
    pub fn set_comment_syntax(&mut self, buffer: BufferId, syntax: Option<CommentSyntax>) {
        let value = syntax.map_or_else(Value::nil, |s| Value::Str(s.text()));
        let _ = self.set_setting_local(COMMENT_SYNTAX, buffer, value);
    }
}

/// Comment or uncomment the lines `first..=last`. A buffer with no known comment syntax is
/// left alone and the echo area says so.
pub(crate) fn toggle(ed: &mut Editor, buffer: BufferId, first: usize, last: usize) -> Outcome {
    let Some(syntax) = ed.comment_syntax(buffer) else {
        ed.set_message(format!(
            "No comment syntax is known for this buffer ({SET_COMMENT_SYNTAX} sets one)"
        ));
        return Ok(());
    };
    rewrite_lines(ed, buffer, first, last, |lines| syntax.toggle(lines))
}

/// `evil-commentary-line`: the current lines, or the lines of the selection.
fn toggle_current_lines(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let span = selection_span(ed, inv.buffer)?;
    let buf = ed.buf(inv.buffer)?;
    let (first, last) = match span {
        Some(Span::Lines(first, last)) => (first, last),
        Some(Span::Chars(start, end)) => (
            buf.line_of(start),
            buf.line_of(end.saturating_sub(1).max(start)),
        ),
        None => {
            let first = buf.line_of(buf.point());
            (first, first.saturating_add(count_of(inv).unwrap_or(1) - 1))
        }
    };
    if span.is_some() {
        let start = ed.selection().map(|selection| selection.start);
        ed.evil_set_state(EvilState::Normal);
        if let Some(start) = start {
            ed.set_point(inv.buffer, start)?;
        }
    }
    toggle(ed, inv.buffer, first, last)
}

fn set_syntax(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let text = match inv.args.first() {
        Some(Value::Str(text)) => text,
        Some(_) => {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                format!("{SET_COMMENT_SYNTAX} takes a string"),
            ))
        }
        None => {
            return ed.prompt(Prompt::new(
                "Comment syntax (a file extension, or the start and the end of a comment): ",
                PromptAction::Command(SET_COMMENT_SYNTAX.to_owned()),
            ));
        }
    };
    let syntax = CommentSyntax::parse(text);
    let message = match &syntax {
        Some(syntax) if syntax.end.is_empty() => format!("Comments start with {}", syntax.start),
        Some(syntax) => format!("Comments are {} ... {}", syntax.start, syntax.end),
        None => "Comments are as the file name says".to_owned(),
    };
    ed.set_comment_syntax(inv.buffer, syntax);
    ed.set_message(message);
    Ok(())
}

/// The setting `comment-syntax`, which exists whether evil is on or not (filling reads
/// it too).
pub(crate) fn define_setting(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            COMMENT_SYNTAX,
            crate::package::SettingKind::Str,
            Value::nil(),
            "How lines are commented out (gc, filling), whatever the file name says: a file \
             name extension (rs, py, el), or the text that starts a comment followed after a \
             blank by the text that ends it (//, /* */). Unset: as the file name says. Usually \
             a buffer's own (set-comment-syntax).",
        )
        .local(),
        None,
    );
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};

    ed.define_command(
        Command::new(
            "evil-commentary",
            Reversible,
            "Comment or uncomment the lines the next motion or text object touches, or the \
             lines of the selection (gcc for the current line). If every line that is not blank \
             is a comment the comments are taken off; otherwise those lines are commented out.",
            here!(),
        )
        .keys(&[(NORMAL, "g c"), (OPERATOR, "g c"), (VISUAL, "g c")])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::Comment)),
    );
    ed.define_command(
        Command::new(
            "evil-commentary-yank",
            Reversible,
            "Copy what the next motion or text object covers, or the selection, into the \
             register, then comment or uncomment its lines (gyy for the current line).",
            here!(),
        )
        .keys(&[(NORMAL, "g y"), (OPERATOR, "g y"), (VISUAL, "g y")])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::CommentYank)),
    );
    ed.define_command(
        Command::new(
            "evil-commentary-line",
            Reversible,
            "Comment or uncomment the current line, count lines, or the lines of the selection.",
            here!(),
        )
        .keys(&[(NORMAL, "s-/"), (VISUAL, "s-/"), (EVIL_INSERT_LAYER, "s-/")])
        .run(toggle_current_lines),
    );
    ed.define_command(
        Command::new(
            SET_COMMENT_SYNTAX,
            Local,
            "Set how lines of the current buffer are commented out, whatever its file name says. \
             The argument is a file extension (rs, py, el) or the text that starts a comment, \
             followed after a blank by the text that ends it if comments do not run to the end \
             of the line (//, /* */). An empty argument goes back to the file name. Without an \
             argument it is read in the minibuffer.",
            here!(),
        )
        .run(set_syntax),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toggled(syntax: &CommentSyntax, text: &str) -> String {
        let mut lines: Vec<Line> = text
            .split('\n')
            .map(|line| Line {
                chars: line.chars().collect(),
                mark: None,
            })
            .collect();
        syntax.toggle(&mut lines);
        lines
            .iter()
            .map(|line| line.chars.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_table_knows_the_owners_languages() {
        for (name, start, end) in [
            ("main.rs", "//", ""),
            ("init.rkt", ";", ""),
            ("x.lisp", ";", ""),
            ("init.el", ";", ""),
            ("x.scm", ";", ""),
            ("flake.nix", "#", ""),
            ("run.sh", "#", ""),
            ("x.py", "#", ""),
            ("Cargo.toml", "#", ""),
            ("ci.yaml", "#", ""),
            ("ci.yml", "#", ""),
            ("Main.hs", "--", ""),
            ("Nat.agda", "--", ""),
            ("Basic.lean", "--", ""),
            ("note.typ", "//", ""),
            ("paper.tex", "%", ""),
            ("x.c", "//", ""),
            ("x.h", "//", ""),
            ("x.cpp", "//", ""),
            ("README.md", "<!--", "-->"),
            ("index.html", "<!--", "-->"),
            ("site.css", "/*", "*/"),
            ("app.js", "//", ""),
            ("app.ts", "//", ""),
            ("app.tsx", "//", ""),
            ("init.lua", "--", ""),
            ("/src/Makefile", "#", ""),
            ("justfile", "#", ""),
            ("UPPER.RS", "//", ""),
        ] {
            let syntax =
                CommentSyntax::for_path(Path::new(name)).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(
                (syntax.start.as_str(), syntax.end.as_str()),
                (start, end),
                "{name}"
            );
            assert_eq!(syntax.doubled, start == ";", "{name}");
        }
        for name in ["notes.txt", "README", "x.unknown", ""] {
            assert_eq!(CommentSyntax::for_path(Path::new(name)), None, "{name}");
        }
    }

    #[test]
    fn the_argument_of_set_comment_syntax() {
        assert_eq!(CommentSyntax::parse("rs"), Some(CommentSyntax::line("//")));
        assert_eq!(
            CommentSyntax::parse(".el"),
            Some(CommentSyntax::doubled(";"))
        );
        assert_eq!(
            CommentSyntax::parse(" REM "),
            Some(CommentSyntax::line("REM"))
        );
        assert_eq!(
            CommentSyntax::parse("{- -}"),
            Some(CommentSyntax::block("{-", "-}"))
        );
        assert_eq!(CommentSyntax::parse("  "), None);
    }

    #[test]
    fn lines_are_commented_at_the_common_indentation_and_blank_lines_are_left() {
        let rust = CommentSyntax::line("//");
        let html = CommentSyntax::block("<!--", "-->");
        for (syntax, text, want) in [
            (&rust, "a", "// a"),
            (&rust, "  a\n\n    b\n  ", "  // a\n\n  //   b\n  "),
            (&rust, "\ta\n  b", "// \ta\n//   b"),
            (&rust, "\t\ta\n\tb", "\t// \ta\n\t// b"),
            // One line that is not a comment: all are commented out, again.
            (&rust, "// a\nb", "// // a\n// b"),
            (&rust, "", ""),
            (&rust, "  \n\t", "  \n\t"),
            (&html, "a\n  b  ", "<!-- a -->\n<!--   b -->  "),
            (&rust, "é ü", "// é ü"),
        ] {
            assert_eq!(toggled(syntax, text), want, "{text:?}");
        }
    }

    #[test]
    fn comments_are_taken_off_when_every_line_has_one() {
        let rust = CommentSyntax::line("//");
        let lisp = CommentSyntax::doubled(";");
        assert_eq!(toggled(&lisp, "(a)\n  b"), ";; (a)\n;;   b");
        let css = CommentSyntax::block("/*", "*/");
        for (syntax, text, want) in [
            (&rust, "// a", "a"),
            (&rust, "//a", "a"),
            (&rust, "  // a\n\n  //   b", "  a\n\n    b"),
            (&rust, "/// doc\n//! x\n//", "doc\n! x\n"),
            (&lisp, "; a\n;; b\n;;; c\n;;", "a\nb\nc\n"),
            (&css, "/* a */\n  /*b*/  ", "a\n  b  "),
            (&css, "/**/", ""),
            // Not a whole comment: the line is commented out instead.
            (&css, "/* a", "/* /* a */"),
        ] {
            assert_eq!(toggled(syntax, text), want, "{text:?}");
        }
    }
}
