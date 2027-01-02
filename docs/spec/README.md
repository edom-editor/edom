# edom's specification

Each part of edom has a specification here: what it must do, stated precisely enough that a
second implementation could be written from it and a test could check every rule. The
reference documents (`docs/reference/`) say how to use edom; the decisions
(`docs/design/decisions/`) say why it is as it is; these say exactly what it does.

When a specification and the code disagree, the specification records the disagreement under
**Divergences** until one of them is changed; neither is silently right.

## Conventions

- **MUST**, **MUST NOT**, **SHOULD** and **MAY** are used as in RFC 2119.
- Rules are numbered within their file (`R1`, `R2`, ...) and never renumbered; a removed rule
  stays as "withdrawn". A rule is cited as `spec/FILE#R7`.
- Positions, lengths and offsets say their unit every time: characters (Unicode scalar
  values), bytes (UTF-8), UTF-16 code units, lines (1-based unless said), columns.
- Names are the ones a user or package author sees (commands, settings, hooks, keymaps,
  Lisp functions, Rust items in `edom_api`), as written.
- Times say their clock: the editor's monotonic clock, wall time (UTC), or a test's injected
  clock.

## Template

Each file has these sections, in this order; a section with nothing in it says "None".

1. **Scope**: what this part is responsible for, and what it is not.
2. **Terms**: definitions used below.
3. **Interface**: every command (name, effect class, keys by default), setting (name, type,
   default, who may set it), hook or event (name, when it runs, arguments, current buffer),
   service, Lisp function and Rust API item this part exposes, each with its contract.
4. **Behaviour**: the numbered rules.
5. **State and persistence**: what it keeps in memory, what it writes to disk, the exact file
   formats (a grammar or a schema), and what happens to an unreadable file.
6. **Errors**: every error a user or caller can see: its kind, its message, when.
7. **Security**: the principal it acts as, the grants it checks, what untrusted input reaches
   it and how that is bounded.
8. **Performance**: bounds the part must keep (time on the editor thread, memory), with the
   bench or test that measures each.
9. **Conformance**: for each rule, the test that checks it (`path::test_name`), and the rules
   no test checks yet.
10. **Divergences**: where the code does not do what the rules say, or the rules are unsure.

## Index

The index is kept by area; each entry is one file.

### Lisp

- [lisp/control-language.md](lisp/control-language.md): the control Lisp as a language: reader, values and truth, definitions, errors, numbers, `format` and `message`.
- [lisp/control-library.md](lisp/control-library.md): every function the control Lisp exports, by area, with its contract, errors and protocol message.
- [lisp/runtime.md](lisp/runtime.md): the Lisp runtime process: startup, handshake, init files, invokes and budgets, cancellation, guards, crash and restart.
- [lisp/elisp-lite.md](lisp/elisp-lite.md): elisp-lite: the supported language, buffers, hooks and modes, unsupported names, guarded packages, the corpus.

### Package system

- [packages-system/packages.md](packages-system/packages.md): native, Lisp and Elisp packages, `use-package`, fetching, the store and lock file, trust, dependencies and lazy loading.

### Security

- [security/principals.md](security/principals.md): who each request is for at every depth, the commands a guarded principal may run, prompts answered only by their opener.
- [security/grants-trust.md](security/grants-trust.md): grants and trusted directories, their questions and files, the typed-ahead delay, what each feature checks before running a project's code.
- [security/broker.md](security/broker.md): the file, network, process and secret choke points, the Racket guard of guarded code, and the Seatbelt sandbox spike.

### Platform

- [platform/processes.md](platform/processes.md): running programs (commands, runners, pipes, ptys, kill, exit, budgets, cancellation) and `terminal-run`.
- [platform/terminals.md](platform/terminals.md): terminals over libghostty, edom-ptyd's protocol, sessions and remote hosts, terminals in the session file.
- [platform/remote-control.md](platform/remote-control.md): remote control API 4, method by method, and the edit server (`edom-edit`).
- [platform/remote-files.md](platform/remote-files.md): files and programs on other machines à la TRAMP: remote file names, the shared ssh connection, the agent's file and program services, remote buffers, trust with hosts (designed, not built).

### Engine

- [engine/rendering.md](engine/rendering.md): the frame pipeline, what is drawn where, long lines, scaling, the latency gate.
- [engine/faces-themes.md](engine/faces-themes.md): faces, themes and mode-line segments.
- [engine/syntax.md](engine/syntax.md): syntax highlighting and choosing a file's major mode.

### Shell

- [shell/app.md](shell/app.md): the macOS app: start, flags, input, panics, safe mode, quitting, the bundle, one instance.
- [shell/film.md](shell/film.md): films of scripted runs (`film`, `pace`, `caption`, `size`) and the demo made of them (`just demo`).

### Web

- [web/browser.md](web/browser.md): web pages: the mirror, page keys, history, profiles, downloads, the blocker, extensions, reader.
- [web/pdf.md](web/pdf.md): PDF buffers: text model, keys, search, saving, the PDFKit view, following the file, SyncTeX.
- [web/browser-security.md](web/browser-security.md): the browser against pages, networks and extensions: what WebKit gives, what edom adds, the page bridge, the bar, transport, downloads, privacy, permissions.

### Core model

- [core/tree.md](core/tree.md): the node tree: node kinds, ids, parents, authority, roles, attributes, the journal, detached trees.
- [core/text.md](core/text.md): buffers and text: the rope, positions and their units, lines, marks, properties, ranges, faces, read-only, long lines.
- [core/transactions.md](core/transactions.md): transactions and the one undo log: sources, steps, the undo tree, its limits, the visualizer, per-file undo histories.
- [core/files.md](core/files.md): visiting, saving, the save writer, auto-revert, auto-save and recovery, the file-system trait.
- [core/session.md](core/session.md): the session file and every other persisted file: formats, backups, broken and unsaved files, the start marker, safe mode.
- [core/windows.md](core/windows.md): windows, splits, workspaces, frames, the selected window, window points and starts, windmove, what is saved.

### Packages

- [`packages/model.md`](packages/model.md): the package model for every language: the catalogue, the export registry, one manifest, runtimes, features and their providers, assembling an app (designed, not built).
- [`packages/api.md`](packages/api.md): the package API (`edom_api`) as a contract: `Ed`'s groups, registration, settings, `PACKAGE_API_VERSION`, the facade test's rules.
- [`packages/dist.md`](packages/dist.md): what an app is made of: the core's own package, a distribution's list, `edom_dist::main!`.
- [`packages/remote-control.md`](packages/remote-control.md): the switches for the control socket.
- The other packages' spec files are in their own repositories (decision 0182), each at
  `docs/spec/packages/NAME.md`, checked there with this repository's `scripts/check-spec.py
  --refs`: `~/edom-packages/edom-agda` (Agda's front end), `edom-bookmark` (bookmarks and
  the floccus sync), `edom-dired` (directory buffers), `edom-envrc` (project environments
  from direnv), `edom-helia` (the helia notes client), `edom-jinx` (spell checking),
  `edom-latex` (LaTeX as AUCTeX builds it, a control Lisp package), `edom-lsp` (the language-server client),
  `edom-vc` (what the version control porcelains share), `edom-magit` (the git porcelain),
  `edom-majutsu` (the jj porcelain), `edom-marginalia` (annotations beside prompts'
  candidates), `edom-review` (reviewing a change with an agent) and `edom-wgrep` (editing an
  exported search).

### Input and commands

- [input/keymaps.md](input/keymaps.md): key syntax, macOS keys, layers and precedence, lookup and dispatch, the leader, describe-key, which-key, held keys.
- [input/commands.md](input/commands.md): commands, effect classes, invocation and the prefix argument, the command loop, budgets, cancellation, run-command.
- [input/evil.md](input/evil.md): evil's states, operators, motions, text objects, register, visual state, marks, ex commands, `.` repeat.
- [input/kmacro.md](input/kmacro.md): keyboard macros: recording, playing in slices, evil's `q` and `@` and their registers, the question before an external command, secrets and prompts, bounds, principals.
- [input/emacs-editing.md](input/emacs-editing.md): the mark and region, kills and yanks, word, sexp and paragraph motion, case, query-replace, filling, comment-dwim.
- [input/minibuffer.md](input/minibuffer.md): prompts and the Lisp readers, matching and ranking, history and picks, secrets, annotations, embark and wgrep.
- [input/settings-hooks-modes.md](input/settings-hooks-modes.md): the settings registry, events and hooks, minor and major modes, advice.
