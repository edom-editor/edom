# Decisions: the language-server client

Same format as `../decisions.md`. Row 8 of `../../notes/porting.md`; the verdict of `../../notes/package-survey.md`
("a native LSP client in Rust, neither package ported"). Surveyed in the owner's configuration
(`~/.emacs.d/`, 2026-11-15):

- **Typst:** eglot with `tinymist`, `typst-lsp` as the alternative (`typst.el`), started only
  when one is on `exec-path`, which direnv sets per project. Diagnostics through flymake;
  `M-g f` is `consult-flymake`.
- **Lean 4:** lsp-mode, only because `~/lean4-mode` is written against it; the server is
  `lake serve` (or `lean --server` for old lakes); diagnostics through flycheck, whose list is
  `flycheck-list-errors`. lean4-mode's own keys (`C-c C-i` infoview and so on) are not done.
- **Rust and Nix:** no language server. flycheck with its `rust` (cargo) and `nix` checkers.
- **Completion:** company in `prog-mode`, `company-idle-delay` 0.2, `company-minimum-prefix-
  length` 2, drawn by company-box; orderless for eglot's capf.
- **Keys:** none on the leader. evil's `gd` (evil-goto-definition, through xref) and `K`
  (evil-lookup); xref's `M-.`, `M-?`, `M-,`; flycheck's `C-c ! n`, `C-c ! p`, `C-c ! l`;
  `M-g f`. No rename, format or code action keys (lsp-mode's `s-l` prefix is not used: `s-`
  keys are the app's in edom).

## LSP-0001 One client in the core, one server per language and root

- **Date:** 2026-11-15
- **Decision:** `core/src/lsp/`. A buffer is attached when it is current and visits a file whose
  extension a configured server claims (`LspServer`: name, language id, extensions, command
  lines to try in order, root markers). The root is the nearest directory with a marker
  (`Cargo.toml`; `lakefile.lean`, `lakefile.toml`, `lean-toolchain`), else the editor's project
  of the file. Defaults, in the order `packages.md` gives: tinymist then typst-lsp, `lake serve`,
  rust-analyzer, nil (rust-analyzer and nil although the owner does not use them in Emacs: they
  are what the tests can run, and harmless when absent). A program not found on `PATH` is
  reported once per language ("No language server for Typst: tinymist or typst-lsp not found
  on PATH") and the buffer is not tried again. The client is off in `Editor::new` (tests and
  benches run no servers) and on in the app.
- **The environment per project** (direnv, `porting.md` row 10) is PROC-0005
  (`docs/design/decisions/process.md`): a server is started in its root's environment, and not before
  direnv has computed it, so tinymist from a project's devShell is found.
- **Not done:** `lean --server` for lakes older than 3.1.

## LSP-0002 JSON: a small module of our own

- **Date:** 2026-11-15
- **Context:** `serde_json` is not in `Cargo.lock`; the rule is to ask before a new dependency.
- **Decision:** `core/src/json.rs`, about 400 lines: a value type (numbers as `f64`, objects in
  order), a reader with a nesting limit of 256, a writer. Parsing runs on the servers' reader
  threads only.
- **Alternatives:** `serde_json` (plus `serde`): faster and better tested, a small swap later if
  the owner agrees.
- **Superseded (2026-11-15) by LSP-0009.**

## LSP-0003 Transport on the server's own threads

- **Date:** 2026-11-15
- **Decision:** The server is started with `spawn_piped` (principal `Core("lsp")`, so the
  capability check sees it). A reader thread splits `Content-Length` frames, parses JSON and
  classifies messages; a writer thread sends what the editor queued, and also holds the one
  delayed request (completion after a pause) until it is due or replaced, and reports requests
  that have waited past their timeout (10 s; 60 s for `initialize`); a third thread drains
  standard error, keeping the last 16 KiB for the message when a server stops. Everything they
  find goes into one inbox and the background waker is called; `poll_background` handles it.
  Requests sent before `initialize` is answered are queued in order. Server requests the client
  must answer: `workspace/configuration` (nulls), `workspace/applyEdit`, `client/registerCapability`,
  `window/workDoneProgress/create`; others get "method not found". A timed-out request is
  cancelled with `$/cancelRequest`. No automatic restart: `M-x lsp-restart`.

## LSP-0004 Incremental sync from an edit journal in the buffer

- **Date:** 2026-11-15
- **Context:** The transaction log does not keep the text of undo and redo entries, and
  positions must be computed against the text before each edit.
- **Decision:** A buffer can keep a journal (`core/src/ranges.rs`): its two raw edit functions,
  which every edit of any source goes through (keys, Lisp batches, undo, redo, rollbacks),
  record each insertion and deletion as a line and UTF-16 column range of the text before it
  plus the new text. After every command and batch the client takes each attached buffer's
  journal and sends one `didChange` with those changes (or the whole text when the server wants
  full sync, the text was replaced wholesale, or more than 1,024 edits or 1 MiB piled up).
  `didSave` from `save_buffer`, `didClose` from `remove_buffer`. Positions are UTF-16, the
  protocol's default, offered as the only `positionEncodings`.

## LSP-0005 Diagnostics are ranges that move with edits

- **Date:** 2026-11-15
- **Context:** `packages.md`: diagnostics, Agda goals and sections need overlay-like ranges.
- **Decision:** A general core primitive, `Editor::add_range(buffer, start, end, owner, face,
  value)`, `remove_range`, `clear_ranges(buffer, owner)`, `ranges`, `ranges_at`; kept in the
  buffer, moved by the same raw edit functions (insertion before or at the start moves a range,
  inside grows it, at the end stays outside; deletion shrinks it, to empty), not in the undo
  log, not saved. A `publishDiagnostics` replaces the `"lsp"` ranges of the buffer, with faces
  `error`, `warning`, `info`, `hint` and the value `(severity message)`. The renderer underlines
  ranges with those faces (`engine/src/leaf.rs`, a 2 px bar in a fixed colour per severity,
  not yet from the theme). The message of a diagnostic is shown in the echo area when point
  arrives on it and nothing else was said; `M-g n` / `M-g p` (next-error and previous-error,
  which flycheck also serves) move to the next or previous one (wrapping) and show it; `M-g f`
  lists them in a picker with preview. flycheck's own `C-c ! n`, `C-c ! p` and `C-c ! l` are not
  bound: the core leaves `C-c` free for Lisp commands (`core/tests/editor.rs`,
  `keys_reserved_for_lisp_commands_are_free`). Whether to give them up there is the owner's call.
- **Not done:** ranges over the protocol (Agda's front end will want them from Lisp); drawing
  them in the mode line count; diagnostics of files no buffer shows.

## LSP-0006 Locations in the picker, read off the editor's thread

- **Date:** 2026-11-15
- **Decision:** A new picker source, `Source::Places`: a list of (path, line, UTF-16 column,
  note). The worker reads each file once to show the line and to turn the column into the byte
  column the picker's targets use; the candidates are `path:line: text` like ripgrep's and are
  previewed as ripgrep's are. Definitions with one answer jump at once and push the old place
  for `M-,`; several, and references, go to the picker.

## LSP-0007 Hover, completion and edits

- **Date:** 2026-11-15
- **Decision:** Hover (`K`) is shown in the echo area, code fences dropped. Completion follows
  company's settings: when a word character was just typed outside normal state and at least two
  word characters are before point, a `textDocument/completion` is queued to go out after 0.2 s
  unless more typing replaces it; `C-M-i` asks at once. The answer is used only if the symbol
  before point still starts where it did. The candidates (sorted by `sortText`, up to 200) are
  narrowed as typing goes on, prefix matches first, then substring matches, and shown in the
  echo area (`[selected]  other  other  (+n)`); the layer `lsp-completion` (above evil's states)
  binds `C-n`/`M-n`, `C-p`/`M-p`, `RET`/`TAB` (insert, one undo step) and `C-g`. Snippets are not
  requested; a snippet sent anyway is reduced to its text. Rename (`M-x lsp-rename`, reading the
  new name with the old as initial input), format (`M-x lsp-format-buffer`, dropped if the buffer
  changed meanwhile) and code actions (`M-x lsp-code-actions`, chosen in the minibuffer) apply
  `WorkspaceEdit`s and `TextEdit`s as one transaction per buffer, visiting files no buffer
  visits and leaving them unsaved, as eglot does.
- **Not done:** (the popup at point is LSP-0008); orderless matching of candidates;
  completion item resolve and documentation; eldoc-style hover on idle; signature help; inlay
  hints; semantic tokens; Lean's infoview and `$/lean/plainGoal`; file watching.

## LSP-0008 Completion in a popup at point, a general engine facility

- **Date:** 2026-11-15
- **Context:** The owner's company is drawn by company-box (`search-and-completion.el`):
  candidates in a box at point with an icon per kind, the selected row highlighted, the
  annotation on the right, ten rows at most, scrolling. LSP-0007 showed them in the echo area.
  Agda's input method (being built at the same time) wants the same box for its candidates.
- **Decision:** A core type and an engine painter, not tied to the language client.
  - **Core** (`core/src/popup.rs`): `Popup { buffer, anchor, rows, selected }`, with
    `PopupRow { kind: Option<PopupKind>, text, annotation }`; `PopupKind` has LSP's 25
    completion kinds (`PopupKind::from_lsp`) and a letter for each. Features own a popup
    under a name: `Editor::set_popup(owner, Some(popup))` shows it (the one set last wins;
    clearing it shows the previous one), `select_popup_row(owner, Some(i))` moves the
    highlight without rebuilding rows, `set_popup(owner, None)` takes it away;
    `Editor::popup()` is what is drawn (only while its buffer is current), and
    `popup_generation()` changes with it. Not in the tree or the undo log; a buffer's popups
    go with it. Keys stay the owner's (a keymap layer).
  - **For the input method**: `editor.set_popup("input-method", Some(Popup::new(buffer,
    start, rows).with_selected(Some(0))))` with `PopupRow::new("→").annotation("to")`,
    then `select_popup_row` as the candidate changes and `set_popup("input-method", None)`.
  - **Engine** (`engine/src/popup.rs`): painted into the scene after everything else, in
    the selected window if it shows the popup's buffer as text (not a page or a terminal),
    when the anchor is in view. The candidates' column starts under the anchor (a kind
    letter in the colour of a matching syntax face to its left), below the anchor's line,
    or above it when only there do all the rows fit (otherwise on the side with more room,
    with fewer rows); pushed left to stay in the window and clipped to it. Up to
    `POPUP_MAX_ROWS` (10) rows, scrolled as company scrolls: just far enough to keep the
    selection in view, from the top for a new popup; a scroll bar when there are more. The
    annotation is right-aligned and dimmed; one too long starts after the candidate and is
    cut at the edge; the popup is at most 80 cells wide. Colours from the theme (background
    half way to the echo area's, the selection colour for the selected row). Because the
    style and layout engines never see it, showing it and moving through it restyle
    nothing, lay out nothing and leave the text, the cursor and the window sizes alone
    (`view/tests/popup.rs`). `Renderer::popup_rects()` says where it went: the box, each
    row, the first candidate shown, the selected row and whether it is above.
  - **The language client** fills it: kind from `CompletionItem.kind`, annotation from
    `labelDetails.description` or else `detail`, on one line. Keys as in LSP-0007; the echo
    area is no longer used for candidates.
- **Cost** (`docs/design/measurements.md`, 2026-11-15): about 25 µs more scene building per frame
  at p50 with ten rows (release, 2000x1200 at scale 2), nothing when no popup is shown.
- **Alternatives:** An element of the chrome tree positioned absolutely (styled by
  `ui.css`, laid out by Taffy): the anchor is known only after the leaves are painted, so it
  would need a second layout pass per frame, and every selection change would restyle. A
  child window from the front end (company-box uses a child frame): every front end would
  need one, and the headless and canvas hosts have none.
- **Not done:** icons (letters stand in); the documentation of the selected candidate
  beside the popup (company-box-doc); mouse clicks on rows; a popup over a terminal or a
  page; a popup in a window other than the selected one.

## LSP-0009 JSON through serde_json

- **Date:** 2026-11-15
- **Context:** `serde_json` came into `Cargo.lock` with tree-sitter (SYN-0001). The owner approved
  using it in place of `core/src/json.rs`.
- **Decision:** `core/src/json.rs` is gone. The client uses `serde_json::Value` (imported as
  `Json` in `core/src/lsp`) with the `preserve_order` feature, so object members keep the order
  they were built or read in, as before and as tree-sitter's build has it. Parsing still runs on
  the servers' reader threads only. A missing member reads as `null` (`value["key"]`), as
  `Json::get` did. Messages are written with `Value`'s compact `Display`, which escapes as the
  old writer did. `edom_core::Json` is no longer exported; a caller uses `serde_json::Value`. The other
  user of the module, `packages/envrc/src/lib.rs` (`direnv export json` and the JSON inside
  `DIRENV_WATCHES`), reads with serde_json too.
- **Differences:** whole numbers stay integers rather than `f64`, so an id or line is never
  rounded; a whole number written as `3.0` no longer reads as an integer (no server sends that).
  serde_json's nesting limit is 128 rather than 256, still far more than any LSP message has.
- **Checked by** the existing tests (`core/tests/lsp.rs`, the transport's framing test,
  direnv's tests).

## LSP-0010 The client is the `lsp` package

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan moves features out of the core; decision 0043 lets
  packages depend on each other's crates.
- **Decision:** `core/src/lsp/` is `packages/lsp` (crate `edom-lsp`, package `lsp`, enabled
  by default, its setting `on` off by default and turned on by the app). Its tests are
  `packages/lsp/tests/lsp.rs`. Command names, keys (`M-.`, `M-?`, `M-,`, `M-g f/n/p`,
  `C-M-i`, the completion layer's, and `g d` / `K` once evil defines its layers), messages
  and behaviour are unchanged. envrc and helia depend on it. The core keeps the popup, the
  edit journal, the picker of places, the places `M-,` goes back to, and asks the package
  for the mode line's server and counts through hooks (decision 0043).
- **Changed:** disabling the package stops every server and clears their diagnostics; the
  servers given with `set_lsp_servers` are forgotten with its state (helia gives its own
  again when its `executable` setting is set). `set_lsp_servers` does nothing while the
  package is disabled.

## LSP-0011 Servers by major mode, in the owner's setting `lsp-server-programs`

- **Revised by** decision 0133: the setting was first named `lsp/server-programs`; it is
  `lsp-server-programs`. Revised by LSP-0013 for what a workspace edit may do.

- **Date:** 2026-11-20
- **Context:** the servers were fixed in `default_lsp_servers` (LSP-0001) and matched by
  file extension, so someone writing TypeScript, Go or C++ had no server and no way to name
  one from the init file. Decision 0101 makes programs the owner's to name, in settings.
- **Decision:** the package's setting `server-programs` (`lsp/server-programs`; a dash-style
  name, so the coming move of package options to `lsp-...` keeps it), in the shape of eglot's
  `eglot-server-programs`: a list of `(MODES . CONTACT)`. MODES is a mode or a list of modes,
  each possibly `(MODE :language-id "id")`; CONTACT is a command line, or one or more command
  lines tried in order (eglot's `eglot-alternatives`), the first whose program is found
  running. A buffer gets the first entry with a mode its major mode is or derives from, as
  eglot matches; `set_lsp_servers` (tests, helia) still works and also matches by extension.
  The document's language id is the entry's `:language-id`, else LSP's identifier for the
  mode (`typescriptreact`, `cpp`, `lean`), else the mode's name without `-ts-mode`/`-mode`.
  The root markers go by the server's program (`Cargo.toml` for rust-analyzer, `go.work` or
  `go.mod` for gopls, `tsconfig.json`/`jsconfig.json`/`package.json` for
  typescript-language-server, `compile_commands.json`/`compile_flags.txt`/`.clangd` for
  clangd, ...), else the project. A buffer whose major mode changes is tried again.
- **Programs:** the setting's kind is `(list-of (cons MODES CONTACT))` with `program` in the
  command lines' first place (the new `SettingKind::Cons`; a setting names programs when its
  kind has a `program` anywhere inside, and the strings in those places are what it grants,
  so `--stdio` is not a program). So only the owner sets it, a fetched package's `setopt` is
  refused, and the package may run what the owner's value names, or the default's. The
  manifest's `programs` (the old `DEFAULT_PROGRAMS`) are gone: the default value grants them.
- **Defaults:** the owner's five first (`helia lsp` for `helia-mode`, before `typst-ts-mode`
  which it derives from; tinymist then typst-lsp; `lake serve`; rust-analyzer; nil), then a
  modest list of common servers, each started only if on `PATH`: typescript-language-server
  `--stdio` for `js-mode`, `typescript-ts-mode` and `tsx-ts-mode`; gopls for `go-ts-mode`;
  clangd for `c-mode` and `c++-mode`; pyright-langserver `--stdio` then pylsp for
  `python-mode`; vscode-html-, vscode-css- and vscode-json-language-server `--stdio`;
  lua-language-server; zls for `zig-mode`; haskell-language-server-wrapper `--lsp` for
  `haskell-mode`. Left out on purpose: bash, YAML, TOML, Markdown and LaTeX servers, and
  alternatives beyond one per language but Python's.
- **Consequences:** a file of these languages in an untrusted directory now asks the trust
  question (SEC-0002) before the program is known to exist, since the project's environment
  (direnv) that might hold it is computed only after trust; a JSON file (`flake.lock`, a
  `package.json`) asks too. Declining is remembered. Setting `server-programs` replaces what
  `set_lsp_servers` gave (helia's `executable` rewrites its entry only when that setting is
  set, so set `helia/executable` after `lsp/server-programs` in an init file that sets both).
- **Alternatives:** eglot's own name, `eglot-server-programs` (the client is not eglot, and
  package options are getting their package's prefix); a server per language rather than per
  mode (eglot and the owner's Emacs name modes); function contacts (no function crosses the
  wire); a trust question per program (decision 0101 rejected it).
- **Tested:** `packages/lsp/tests/lsp.rs`
  (`the_owners_server_programs_choose_a_server_by_the_buffers_major_mode`: a package may not
  set it, the owner's value starts the right fake program with its arguments for a Go and a
  TSX buffer, the second command line when the first is missing, the language ids, nothing
  for a mode no entry names, and a new value serving a buffer left unserved); the unit tests
  of the package (eglot's shapes); `core/tests/settings.rs` (the pair kind);
  `tests/integration/tests/guides.rs` (guide 4's `add-to-list` from a real init file).

## LSP-0012 No trust question for a server that is not installed

- **Date:** 2026-11-20
- **Context:** LSP-0011's defaults name servers for many languages (JSON among them), so
  opening `package.json` or `flake.lock` in a directory not trusted asked the trust
  question even when no server was installed, and nothing would have started.
- **Decision:** process runners can say whether a program is there without starting it
  (`ProcessRunner::installed`: the absolute entries of `PATH`, as `spawn` looks; tests'
  runners by what they have). In a directory not trusted, a buffer whose server's command
  lines all name programs that are not installed, in a project with no `.envrc` that could
  add one, asks nothing and gets no server. In a trusted directory the missing server is
  still reported once, as before.
- **Alternatives:** dropping the JSON default (the same question for every other language
  whose server is absent); asking anyway (a question whose answer changes nothing).

## LSP-0013 Workspace edits all or nothing; no file operations; the folder answered

- **Date:** 2026-11-21
- **Context:** the specification (`spec/packages/lsp.md`) found that a workspace edit was
  checked for every file but applied file by file, so a failure in a later file left the
  earlier ones changed and the server told `applied: false`; that the file operations of
  `documentChanges` (create, rename, delete) were skipped while the edit was answered
  applied; that edits at one position were applied in reverse list order; and that
  `workspace/workspaceFolders` was answered `null` after `initialize` sent one folder and
  announced the capability.
- **Decision:**
  - Every file's buffer is found or visited before any edit; the edits are applied file by
    file, and if one fails the files changed are given their text back (only the part that
    differs is replaced; a buffer that was unmodified is marked so again).
  - A file operation refuses the whole edit (`The language server wanted to KIND a file,
    which edom does not do`); edom announces no `resourceOperations`, so a server should not
    send them. Every failed `workspace/applyEdit` is answered with its `failureReason`.
  - Edits of one list that start at one position are made as one, their texts in the
    list's order.
  - `workspace/workspaceFolders` is answered with the root's folder, as `initialize` sent.
  - The crate's docs name the setting `lsp-server-programs` and say the client is on in an
    interactive session (`global-lsp-mode`), as the code does.
- **Alternatives:** carry out the file operations within the root (a rename must move the
  buffers and their undo and the other servers' documents, and create and delete need the
  file checks a buffer's save goes through; left until a server needs it); undo the
  applied edits through the undo tree (the package API has none per buffer).
- **Tested:** `packages/lsp/tests/lsp.rs`:
  `the_server_is_told_its_folder_and_file_operations_are_refused_with_a_reason`,
  `a_workspace_edit_that_fails_in_one_file_changes_none`; `packages/lsp/src/lib.rs`:
  `edits_at_one_position_apply_in_the_lists_order`,
  `what_differs_is_replaced_to_give_the_text_back`.

## LSP-0014 A server answers only itself, edits only the text it saw, and is bounded

- **Date:** 2026-11-21
- **Context:** the specification's hardening pass (`spec/packages/lsp.md`, section 10)
  found, by reading the code: answers matched by id alone, so any server could answer
  another's `rename`; diagnostics taken for the first document with the URI, whoever sent
  them; `changes` and `documentChanges` both applied; versions ignored, by rename and by
  text-document edits; overlapping edits applied one after another; the root check made on
  the path as written, links not followed; a server whose `initialize` failed left
  Starting for good, its queue growing; untrusting a directory leaving its servers running;
  and no bound on the queue of messages not yet handled, on diagnostics or on work in
  progress.
- **Decision:**
  - A response or timeout is taken only for a request pending from the server it came
    from; anything from a server no longer known is ignored. Diagnostics go only to the
    sending server's documents, at most 10 000 per file, each message cut to 4096
    characters, the mode-line counts counting those kept.
  - A failed or unanswered `initialize` (60 s; `Lsp::set_lsp_initialize_timeout` for tests)
    kills the server and marks it Stopped: its buffers stay attached to it, showing `!`,
    until `lsp-restart`, as a server whose connection closed.
  - `untrust-directory` now runs `trust-changed-hook` (the core told no one before); the
    client stops every server whose root is no longer trusted and leaves its buffers
    unserved until a directory is trusted again. The hook's other handlers (vc, helia) look
    at trust again when it runs, so it running on an untrust starts nothing there.
  - Workspace edits: `documentChanges`, when present, is the edit, and `changes` is not
    read; an integer version must be the buffer's document version, after the edits made
    so far are sent; overlapping edits of one list refuse the edit; the file must be inside
    the root with links resolved (its directory's for a file that does not exist); more than
    1000 files or 100 000 edits refuse it. A rename's answer, like formatting's, is applied
    only if the requesting buffer's version is the one it was asked for.
  - The inbox holds at most 1024 messages and 64 MiB of bodies per server; at either bound
    that server's reader waits (the server then blocks writing), checking every 100 ms
    whether the server was stopped. Nothing is dropped: a dropped answer or diagnostic would
    leave the client wrong, and a server that floods is slowed, not cut off.
  - Framing is strict: an empty line before any `Content-Length` ends the connection, and
    so does input ending after a header line.
  - The mode line's job is one line: title and message each cut to 24 characters, control
    characters as spaces; at most 64 pieces of work are kept per server.
  - Completion looks at every item's sort key (borrowed, no copies) and builds only the 200
    kept, chosen by a linear-time selection.
- **Alternatives:** a request id per server (ids are one counter for the session, as R42
  says, so matching by (server, id) is the same check without a second counter); dropping
  the oldest messages at the inbox's bound (loses answers); checking trust after every
  command instead of on the hook (a lookup per server per command); resolving links with
  the core's `real_path` (not in the package API; `canonicalize` through the broker is).
- **Tested:** `packages/lsp/tests/lsp.rs`: `turning_the_client_off_or_restarting_clears_the_counts`,
  `a_server_that_fails_to_initialize_is_stopped`,
  `one_server_cannot_answer_or_diagnose_for_another`,
  `diagnostics_are_bounded_in_number_and_length`,
  `a_directory_no_longer_trusted_stops_its_servers`,
  `a_rename_for_text_since_changed_is_not_applied`,
  `workspace_edits_are_checked_whole_before_anything_changes`,
  `a_link_out_of_the_root_is_outside_it`; `packages/lsp/src/transport.rs`:
  `a_header_block_without_a_length_or_cut_off_ends_the_connection`,
  `a_full_inbox_holds_the_reader_back_and_drops_nothing`; `packages/lsp/src/lib.rs`:
  `overlapping_edits_are_refused`, `the_job_is_one_short_line`,
  `work_begun_is_bounded_and_the_latest_shown`,
  `the_first_200_candidates_by_sort_text_are_kept`.

## LSP-0015 Idle servers stop after ten minutes once more than eight run

- **Date:** 2026-11-22
- **Context:** a server starts per language and root, and nothing stopped one that served
  no buffer any more: visiting a file in each of 50 crates left 50 `rust-analyzer`s of
  gigabytes each running (`spec/packages/lsp.md` D8).
- **Decision:** the owner's: after each command, while more than 8 servers run, those that
  have served no buffer for `lsp-idle-server-timeout` seconds (default 600) are stopped,
  the longest idle first, and said in `*Messages*`. `0` keeps every server. A buffer that
  needs its server again starts it again. The check runs from `post-command-hook`: no timer
  of its own, so a server goes at the first command after its time.
- **Alternatives:** spec R63's 5 minutes and a cap of 16 with a question (the owner chose
  10 and 8, and the cap is not built); a timer per server (a wake-up the editor does not
  otherwise need).
- **Tested:** `packages/lsp/src/lib.rs::tests::idle_servers_stop_only_past_the_timeout_and_past_eight`.
