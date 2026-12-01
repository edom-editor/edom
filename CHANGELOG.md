# Changelog

There are no releases yet.

## Unreleased

The first public version: everything below exists and has tests, and none of it has been
used by anyone but its author. Interfaces change without notice until a first release.

- **Core**: one tree of nodes for buffers and pages; rope-backed text with property spans;
  every edit a transaction in one log, one undo step per command, an undo tree per buffer
  saved with its file; keymap layers with precedence; commands with effect classes and
  source locations; typed settings; hooks, minor and major modes, advice.
- **Editing**: evil's states, motions, operators, counts, text objects, `.`, marks, the jump
  list, ex commands, surround, commentary, align; Emacs's keys without evil (a subset);
  filling and soft wrapping; line numbers; spell checking with the system's checker; input
  methods (Agda's, TeX's).
- **Help**: `describe-key`, `-function`, `-variable`, `-symbol`, `-mode`, `where-is`, with the
  file and line of every definition; which-key; `*Messages*`.
- **Prompts**: a minibuffer with flex matching, annotations, history, embark-like actions
  and exports; project files, ripgrep search, lines, definitions, recent files, projects.
- **Windows**: splits, workspaces, several frames, a clickable mode line, themes and fonts,
  the session restored at start.
- **Terminals**: libghostty-vt's terminal state, drawn by edom; programs in `edom-ptyd`,
  which outlives edom; terminals on other machines over ssh; `edom-edit` as `EDITOR`.
- **The web**: pages in WKWebView, mirrored into the tree; edom's keys first, link hints,
  find in page, profiles, a content blocker, Safari web extensions, downloads, history,
  bookmarks with floccus sync, PDFs with a cursor, a reader view; a renderer of edom's own
  for HTML and CSS without scripts.
- **Version control**: porcelains for git and jj.
- **Languages**: tree-sitter highlighting for 15 languages; a language-server client for a
  fixed set of servers; Agda's interactive mode.
- **Lisp**: the control Lisp (`#lang control`) in a Racket process, over protocol version
  16; elisp-lite, which loads Elisp libraries unmodified (s.el, dash.el, f.el, ...).
- **Packages**: native packages over the package API (version 14); Lisp packages from git
  with `use-package`, locked, trusted by content hash and held to their declared grants.
- **Remote control**: `edom-ctl` and a token-guarded local socket, off by default.
- **Latency**: a bench of keystroke-to-submit with Lisp in the loop, and GC pauses; target
  p99 under 8 ms.
