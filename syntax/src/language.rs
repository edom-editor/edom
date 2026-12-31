//! The languages edom highlights, how a file's name chooses one, and each one's grammar and
//! highlight query.

use std::borrow::Cow;
use std::path::Path;

/// A language with a grammar and a highlight query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Language {
    Rust,
    Nix,
    Agda,
    Lean,
    Typst,
    Latex,
    Elisp,
    Markdown,
    Racket,
    Scheme,
    Toml,
    Json,
    Bash,
    Python,
    Yaml,
    JavaScript,
    TypeScript,
    /// TypeScript with JSX (`.tsx`), a grammar of its own.
    Tsx,
    Go,
    C,
    Cpp,
    Html,
    Css,
    Lua,
    /// LambekD's surface syntax (`.lamd`), the owner's own (SYN-0010).
    Lamd,
    /// AnTT (`.antt`), Anthropic's proof assistant, by its own grammar (SYN-0012).
    Antt,
}

impl Language {
    /// Every language: the owner's, in the order of his use (docs/notes/porting.md, row 8),
    /// then those a newcomer from Neovim or Zed most likely writes (SYN-0006), then LambekD
    /// (SYN-0010) and AnTT (SYN-0012).
    pub const ALL: [Language; 26] = [
        Language::Rust,
        Language::Nix,
        Language::Agda,
        Language::Lean,
        Language::Typst,
        Language::Latex,
        Language::Elisp,
        Language::Markdown,
        Language::Racket,
        Language::Scheme,
        Language::Toml,
        Language::Json,
        Language::Bash,
        Language::Python,
        Language::Yaml,
        Language::JavaScript,
        Language::TypeScript,
        Language::Tsx,
        Language::Go,
        Language::C,
        Language::Cpp,
        Language::Html,
        Language::Css,
        Language::Lua,
        Language::Lamd,
        Language::Antt,
    ];

    /// The language's name, as the Lisp and the mode line name it.
    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::Nix => "nix",
            Language::Agda => "agda",
            Language::Lean => "lean",
            Language::Typst => "typst",
            Language::Latex => "latex",
            Language::Elisp => "elisp",
            Language::Markdown => "markdown",
            Language::Racket => "racket",
            Language::Scheme => "scheme",
            Language::Toml => "toml",
            Language::Json => "json",
            Language::Bash => "bash",
            Language::Python => "python",
            Language::Yaml => "yaml",
            Language::JavaScript => "javascript",
            Language::TypeScript => "typescript",
            Language::Tsx => "tsx",
            Language::Go => "go",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Html => "html",
            Language::Css => "css",
            Language::Lua => "lua",
            Language::Lamd => "lamd",
            Language::Antt => "antt",
        }
    }

    /// The language called `name` ([`Language::name`]).
    pub fn from_name(name: &str) -> Option<Language> {
        Language::ALL.into_iter().find(|l| l.name() == name)
    }

    /// Index into [`Language::ALL`].
    pub(crate) fn index(self) -> usize {
        self as usize
    }

    /// The language of a file, from its name: the extension, or for some files the whole
    /// name. `None` for a file edom has no grammar for.
    pub fn for_path(path: &Path) -> Option<Language> {
        let name = path.file_name()?.to_str()?;
        let by_name = match name {
            "Cargo.lock" | "uv.lock" | "poetry.lock" => Some(Language::Toml),
            "flake.lock" | ".jjconfig" => Some(Language::Json),
            ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile" | ".zshenv"
            | ".envrc" | "PKGBUILD" => Some(Language::Bash),
            ".emacs" | "Cask" => Some(Language::Elisp),
            _ => None,
        };
        if by_name.is_some() {
            return by_name;
        }
        let extension = path.extension()?.to_str()?;
        Some(match extension {
            "rs" => Language::Rust,
            "nix" => Language::Nix,
            "agda" => Language::Agda,
            "lean" => Language::Lean,
            // helia entries (helia-mode derives from typst-ts-mode).
            "typ" | "hel" | "fx" => Language::Typst,
            "tex" | "sty" | "cls" | "ltx" | "dtx" => Language::Latex,
            "el" => Language::Elisp,
            "md" | "markdown" => Language::Markdown,
            "rkt" | "rktl" | "rktd" => Language::Racket,
            "scm" | "ss" | "sld" | "sls" => Language::Scheme,
            "toml" => Language::Toml,
            "json" | "jsonc" => Language::Json,
            "sh" | "bash" | "zsh" => Language::Bash,
            "py" | "pyi" => Language::Python,
            "yml" | "yaml" => Language::Yaml,
            "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
            "ts" | "mts" | "cts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "go" => Language::Go,
            "c" | "h" => Language::C,
            "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "h++" | "inl" => Language::Cpp,
            "html" | "htm" => Language::Html,
            "css" => Language::Css,
            "lua" => Language::Lua,
            "lamd" => Language::Lamd,
            "antt" => Language::Antt,
            _ => return None,
        })
    }

    /// The grammar.
    pub(crate) fn grammar(self) -> tree_sitter::Language {
        match self {
            Language::Rust => tree_sitter_rust::LANGUAGE.into(),
            Language::Nix => tree_sitter_nix::LANGUAGE.into(),
            Language::Agda => tree_sitter_agda::LANGUAGE.into(),
            Language::Lean => tree_sitter_lean4::language(),
            Language::Typst => codebook_tree_sitter_typst::LANGUAGE.into(),
            Language::Latex => codebook_tree_sitter_latex::LANGUAGE.into(),
            Language::Elisp => tree_sitter_elisp::LANGUAGE.into(),
            Language::Markdown => tree_sitter_md::LANGUAGE.into(),
            Language::Racket => tree_sitter_racket::LANGUAGE.into(),
            Language::Scheme => tree_sitter_scheme::LANGUAGE.into(),
            Language::Toml => tree_sitter_toml_ng::LANGUAGE.into(),
            Language::Json => tree_sitter_json::LANGUAGE.into(),
            Language::Bash => tree_sitter_bash::LANGUAGE.into(),
            Language::Python => tree_sitter_python::LANGUAGE.into(),
            Language::Yaml => tree_sitter_yaml::LANGUAGE.into(),
            Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Language::Go => tree_sitter_go::LANGUAGE.into(),
            Language::C => tree_sitter_c::LANGUAGE.into(),
            Language::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Language::Html => tree_sitter_html::LANGUAGE.into(),
            Language::Css => tree_sitter_css::LANGUAGE.into(),
            Language::Lua => tree_sitter_lua::LANGUAGE.into(),
            Language::Lamd => tree_sitter_lamd::LANGUAGE.into(),
            Language::Antt => tree_sitter_antt::LANGUAGE.into(),
        }
    }

    /// The highlight query: the grammar repository's own (MIT) where it has one, ours
    /// (`syntax/queries/`, 0BSD) where it has none. docs/design/decisions/syntax.md lists
    /// which. A grammar that extends another is highlighted with the other's query and then
    /// its own, as its repository's `tree-sitter.json` says (C++ after C, TypeScript after
    /// JavaScript); later patterns win.
    pub(crate) fn highlight_query(self) -> Cow<'static, str> {
        let joined = |parts: &[&str]| Cow::Owned(parts.join("\n"));
        Cow::Borrowed(match self {
            Language::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY,
            Language::Nix => tree_sitter_nix::HIGHLIGHTS_QUERY,
            Language::Agda => tree_sitter_agda::HIGHLIGHTS_QUERY,
            Language::Lean => include_str!("../queries/lean.scm"),
            Language::Typst => include_str!("../queries/typst.scm"),
            Language::Latex => include_str!("../queries/latex.scm"),
            Language::Elisp => tree_sitter_elisp::HIGHLIGHTS_QUERY,
            Language::Markdown => {
                return joined(&[
                    tree_sitter_md::HIGHLIGHT_QUERY_BLOCK,
                    include_str!("../queries/markdown.scm"),
                ])
            }
            Language::Racket => tree_sitter_racket::HIGHLIGHTS_QUERY,
            Language::Scheme => tree_sitter_scheme::HIGHLIGHTS_QUERY,
            Language::Toml => tree_sitter_toml_ng::HIGHLIGHTS_QUERY,
            Language::Json => tree_sitter_json::HIGHLIGHTS_QUERY,
            Language::Bash => tree_sitter_bash::HIGHLIGHT_QUERY,
            Language::Python => tree_sitter_python::HIGHLIGHTS_QUERY,
            Language::Yaml => tree_sitter_yaml::HIGHLIGHTS_QUERY,
            Language::JavaScript => {
                return joined(&[
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                ])
            }
            Language::TypeScript => {
                return joined(&[
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                ])
            }
            Language::Tsx => {
                return joined(&[
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                ])
            }
            Language::Go => {
                return joined(&[
                    tree_sitter_go::HIGHLIGHTS_QUERY,
                    include_str!("../queries/go.scm"),
                ])
            }
            Language::C => tree_sitter_c::HIGHLIGHT_QUERY,
            Language::Cpp => {
                return joined(&[
                    tree_sitter_c::HIGHLIGHT_QUERY,
                    tree_sitter_cpp::HIGHLIGHT_QUERY,
                ])
            }
            Language::Html => tree_sitter_html::HIGHLIGHTS_QUERY,
            Language::Css => tree_sitter_css::HIGHLIGHTS_QUERY,
            Language::Lua => tree_sitter_lua::HIGHLIGHTS_QUERY,
            Language::Lamd => tree_sitter_lamd::HIGHLIGHTS_QUERY,
            Language::Antt => tree_sitter_antt::HIGHLIGHTS_QUERY,
        })
    }

    /// The language's second grammar, for the text inside some nodes of its tree: Markdown's
    /// blocks and the text in them are two grammars. `None` for every other language.
    // See spec/engine/syntax#R59.
    pub(crate) fn inline(self) -> Option<InlineGrammar> {
        match self {
            Language::Markdown => Some(InlineGrammar {
                grammar: tree_sitter_md::INLINE_LANGUAGE.into(),
                nodes: "[(inline) (pipe_table_cell)] @inline",
                gaps: "block_continuation",
                query: [
                    tree_sitter_md::HIGHLIGHT_QUERY_INLINE,
                    include_str!("../queries/markdown-inline.scm"),
                ]
                .join("\n"),
            }),
            _ => None,
        }
    }
}

/// A grammar for the text inside some nodes of a language's tree ([`Language::inline`]).
pub(crate) struct InlineGrammar {
    pub grammar: tree_sitter::Language,
    /// A query of the language's own grammar: the nodes whose text is this grammar's.
    pub nodes: &'static str,
    /// The kind of those nodes' children that are not part of the text: what starts the
    /// next line inside a quote or a list item.
    pub gaps: &'static str,
    /// The highlight query.
    pub query: String,
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: engine/syntax#R1
    #[test]
    fn names_round_trip() {
        for language in Language::ALL {
            assert_eq!(Language::from_name(language.name()), Some(language));
            assert_eq!(Language::ALL[language.index()], language);
        }
        assert_eq!(Language::from_name("cobol"), None);
    }

    // spec: engine/syntax#R2
    #[test]
    fn files_choose_their_language() {
        let of = |name: &str| Language::for_path(Path::new(name));
        assert_eq!(of("src/main.rs"), Some(Language::Rust));
        assert_eq!(of("/etc/nixos/flake.nix"), Some(Language::Nix));
        assert_eq!(of("flake.lock"), Some(Language::Json));
        assert_eq!(of("Cargo.lock"), Some(Language::Toml));
        assert_eq!(of("Everything.agda"), Some(Language::Agda));
        assert_eq!(of("Main.lean"), Some(Language::Lean));
        assert_eq!(of("notes/entry.typ"), Some(Language::Typst));
        assert_eq!(of("paper.tex"), Some(Language::Latex));
        assert_eq!(of("init.el"), Some(Language::Elisp));
        assert_eq!(of("README.md"), Some(Language::Markdown));
        assert_eq!(of("main.rkt"), Some(Language::Racket));
        assert_eq!(of("lib.scm"), Some(Language::Scheme));
        assert_eq!(of(".envrc"), Some(Language::Bash));
        assert_eq!(of("a.py"), Some(Language::Python));
        assert_eq!(of("ci.yml"), Some(Language::Yaml));
        assert_eq!(of("app.js"), Some(Language::JavaScript));
        assert_eq!(of("Button.jsx"), Some(Language::JavaScript));
        assert_eq!(of("index.ts"), Some(Language::TypeScript));
        assert_eq!(of("App.tsx"), Some(Language::Tsx));
        assert_eq!(of("main.go"), Some(Language::Go));
        assert_eq!(of("main.c"), Some(Language::C));
        assert_eq!(of("stdio.h"), Some(Language::C));
        assert_eq!(of("main.cpp"), Some(Language::Cpp));
        assert_eq!(of("vec.hpp"), Some(Language::Cpp));
        assert_eq!(of("index.html"), Some(Language::Html));
        assert_eq!(of("site.css"), Some(Language::Css));
        assert_eq!(of("init.lua"), Some(Language::Lua));
        assert_eq!(of("lamd/Chars/Section2.lamd"), Some(Language::Lamd));
        assert_eq!(of("src/Cubical/Base.antt"), Some(Language::Antt));
        assert_eq!(of("LICENSE"), None);
        assert_eq!(of("photo.png"), None);
    }
}
