# A tour of edom

What edom does, in clips and a list. Each clip was filmed from the app itself, and the keys
are shown at the bottom right. Everything but the demo's own leader keys for terminals
(`SPC t`) and evaluation (`SPC e`) is a default key ([all of them](reference/keys.md)). The
repositories, notes and papers in the clips are made up.

The [README](../README.md) has four more: a terminal's output put into a web form, help on
any key, search results edited, and a review of an agent's change.

## Editing

evil's operators, text objects and counts work on text, and `.` repeats the last change. The
undo tree keeps every branch and is saved with the file.

![A word changed, the change repeated with ., and the undo tree walked](images/demo/editing.gif)

Files and definitions are found by parts of their names, and previewed as you go through
them.

![A file found by its name, then a definition in it](images/demo/finding.gif)

With a language server, completion, diagnostics and renaming come from the server:

![A completion from rust-analyzer, and a method renamed in two files](images/demo/code.gif)

and so do definitions and references:

![Go to definition and back, and a list of references](images/demo/definition.gif)

## Terminals

Terminals are powered by libghostty, the terminal engine of [Ghostty](https://ghostty.org):
it reads what programs write and keeps the terminal's state, and edom draws it. In normal
state the scrollback is text to search, select and yank.

![A file's name yanked from a command's output and pasted in a second terminal](images/demo/terminals.gif)

Programs run in a daemon of edom's ([how](terminal-sessions.md)), so they are still there
when you start edom again.

A workspace keeps its own buffers and windows:

![Magit and a terminal opened in one workspace, then the other and back](images/demo/workspaces.gif)

## The web

A page is a buffer. `f` labels its links, `/` searches it, and `H` goes back.

![A link followed by its hint, a word found in the page, and back](images/demo/browsing.gif)

Images and PDFs open in buffers too, with keys to zoom, search and turn pages.

## Git and jj

[magit](https://github.com/edom-editor/edom-magit), written again for edom: one hunk of a
file is staged and committed.

![One of two hunks staged and committed from the status buffer](images/demo/git.gif)

Commits selected in the log make a range to compare:

![Commits selected in the log, and the diff of their range](images/demo/commits.gif)

[majutsu](https://github.com/edom-editor/edom-majutsu) does the same for jj. What a rebase
moves, and where to, is picked in the log's graph.

![A jj change shown, and a branch rebased by picking in the log](images/demo/jj.gif)

## Proofs, papers and notes

[Agda](https://github.com/edom-editor/edom-agda)'s interactive mode, with its input method:

![Goals listed, a case split, holes filled, and Unicode typed by its name](images/demo/agda.gif)

[LaTeX](https://github.com/edom-editor/edom-latex) is built in the background, and its
errors are visited in the source. The PDF opens in a window beside it, and a key goes from
a place in the source to the same place in the PDF.

![A LaTeX error visited and mended, and the paper built again](images/demo/latex.gif)

[Notes with helianthus](https://github.com/edom-editor/edom-helia), which are linked Typst
entries:

![A note found by its title, a link followed, the page rendered, and backlinks](images/demo/notes.gif)

## Lisp and packages

A command is written in the scratch buffer, bound to a key and used. Help shows where it was
defined.

![A command defined in Lisp, bound, run, and asked about](images/demo/lisp.gif)

A package fetched from git runs nothing until you trust it
([trust and powers](guide/07-trust.md)).

Themes change the whole window as you go through them, web pages excepted:

![load-theme previewing seven themes](images/demo/themes.gif)

## What works

- Editing: evil with text objects, marks, macros, ex commands, surround and commentary, or
  Emacs's keys; an undo tree; which-key; spell checking with macOS's checker.
- Highlighting with tree-sitter for Rust, Nix, Agda, Lean 4, Typst, LaTeX, Emacs Lisp,
  Markdown, Racket, Scheme, TOML, JSON, Bash, Python, YAML, JavaScript, TypeScript, Go, C,
  C++, HTML, CSS, Lua, LambekD and AnTT.
- Finding: completion after vertico, orderless and marginalia, with embark's actions and
  exports; ripgrep as you type; recent files, lines, definitions, bookmarks.
- Languages: a [language-server client](https://github.com/edom-editor/edom-lsp) after
  eglot, for rust-analyzer, tinymist, `lake serve`, nil and the servers you name.
- The web, in the system's web view (WKWebView): link hints, a content blocker with filter
  lists fetched at run time, a reader view, and Safari extensions that other apps install.
- Files: [dired](https://github.com/edom-editor/edom-dired), and
  [envrc](https://github.com/edom-editor/edom-envrc) for the environment of each project.
- Elisp libraries, unmodified: s.el and dash.el pass all their own tests, f.el 218 of 227.
  Of a wider corpus with GNU Emacs's suites for seq, map, cl-lib and subr-x, 456 of 574
  tests pass ([2026-11-20](design/measurements.md)).
- Packages in Lisp, fetched from git with `use-package` and locked by commit and content;
  native packages in Rust; programs in other languages
  ([how](reference/packages.md)).
- [Remote control](reference/remote-control.md): `edom-ctl` lets a script or an agent open
  files in edom and run commands. It is off by default, and reading edom back is a setting
  of its own.
- Workspaces, splits, several frames, and the session restored at the next start.
