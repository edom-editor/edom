# Packages the owner relies on, and how edom gets each one

Decision 0018: each Emacs package the owner uses is either ported natively (Rust in the core,
commands in the control Lisp) or, where its primitive surface is small, run later on edom's own
Elisp front end (`lisp/elisp-lite`). This is the study that decides which. GNU Emacs, neomacs and
the packages' sources were read for behaviour only; nothing here is taken from them, and nothing
from them goes into the repository.

Surveyed 2026-11-15 from the owner's configuration (`~/.emacs.d/`) and the
sources Emacs actually loads:

| Package | Version and source read |
|---|---|
| agda2-mode | Agda 2.9.0's `emacs-mode/` (found with `agda --emacs-mode locate`) |
| helia | `helia-0.1.0`'s `share/emacs/site-lisp/`, the build `helia` on `PATH` ships (0BSD, the owner's own) |
| magit | nix `magit-20260822.1158`, `magit-section-20260731.2248`, `transient-20260825.819`, `with-editor-20260731.2234` |
| majutsu | 0.6.0, `~/.emacs.d/elpa/majutsu` (package-vc) |
| eglot | the copy in Emacs 30.2 (`lisp/progmodes/eglot.el`, with `jsonrpc.el`) |
| lsp-mode | `~/.emacs.d/elpa/lsp-mode-20250617.2256`, loaded by `~/lean4-mode` |
| evil-collection | `~/.emacs.d/elpa/evil-collection-20250331.1556`, the four modes the config initialises |

## How the counts were made

Lines of each package's own `.el` files that match a pattern for each facility (for example
`(make-overlay`, `overlay-put`, `overlays-in` and the rest for "overlays"). They count call
sites, roughly; a facility reached through a package's own wrapper is counted once at the wrapper.
magit's column leaves out magit-section and transient, which have their own columns. The first row counts non-blank lines; sizes in the
sections below are `wc -l` totals.

| Facility | agda2 | helia | magit | magit-section | transient | majutsu | lsp-mode (core 2 files) | eglot + jsonrpc |
|---|---|---|---|---|---|---|---|---|
| Non-blank lines | 4,812 | 4,647 | 32,023 | 2,393 | 5,104 | 23,522 | 9,719 | 4,942 |
| Markers | 0 | 2 | 10 | 13 | 0 | 14 | 5 | 3 |
| Text properties | 30 | 28 | 174 | 28 | 71 | 105 | 54 | 34 |
| Overlays | 25 | 37 | 49 | 31 | 0 | 115 | 17 | 20 |
| Faces (`defface`, attributes) | 37 | 13 | 125 | 6 | 25 | 25 | 17 | 7 |
| font-lock / jit-lock | 36 | 21 | 170 | 20 | 12 | 130 | 20 | 14 |
| Async processes, filters, sentinels | 3 | 24 | 35 | 0 | 1 | 24 | 16 | 22 |
| Synchronous processes | 3 | 1 | 3, plus 423 through magit's git wrappers | 0 | 0 | 1, plus 164 through majutsu's jj wrappers | 1 | 0 |
| Timers | 0 | 10 | 9 | 0 | 2 | 2 | 14 | 15 |
| Syntax tables, sexp motion | 16 | 4 | 6 | 0 | 0 | 0 | 0 | 1 |
| Regexp search and match | 16 | 33 | 288 | 4 | 13 | 141 | 15 | 12 |
| `rx` | 12 | 0 | 0 | 0 | 0 | 3 | 13 | 0 |
| Keymaps | 15 | 63 | 55 | 9 | 34 | 50 | 29 | 10 |
| transient definitions and args | 0 | 0 | 259 | 1 | 13 | 283 | 0 | 0 |
| Windows (`display-buffer`, splits) | 14 | 15 | 110 | 5 | 45 | 70 | 13 | 10 |
| Header and mode line | 0 | 1 | 16 | 4 | 13 | 0 | 0 | 5 |
| `display`, `invisible`, before/after strings | 5 | 11 | 24 | 11 | 5 | 28 | 11 | 4 |
| JSON | 0 | 6 | 0 | 0 | 0 | 6 | 9 | 4, plus jsonrpc |
| EIEIO and generic functions | 5 | 3 | 339 | 198 | 368 | 259 | 20 | 51 |
| `cl-` forms | 41 | 29 | 178 | 38 | 152 | 161 | 159 | 218 |
| Buffer-local variables | 18 | 49 | 136 | 32 | 4 | 176 | 46 | 20 |
| Hooks | 7 | 26 | 127 | 13 | 21 | 60 | 94 | 42 |
| Advice | 2 | 2 | 14 | 2 | 5 | 6 | 4 | 0 |
| Narrowing | 4 | 22 | 26 | 0 | 0 | 12 | 8 | 9 |
| Minibuffer reads | 4 | 35 | 54 | 0 | 5 | 23 | 16 | 9 |
| Version checks, `fboundp`, compat | 6 | 12 | 47 | 13 | 15 | 32 | 29 | 12 |

What elisp-lite has today (its `README.md`): the language, cl-lib's common forms, pcase, regexps
translated to Racket's, text properties on strings, buffer editing and search, the global keymap.
It has no markers, overlays, buffer-local variables, syntax tables, narrowing, processes, timers,
windows, faces, `cl-defstruct`, EIEIO, generic functions or advice. Every column above but the
first few rows is therefore a gap, and EIEIO alone rules out magit, transient and majutsu.

## agda2-mode

**What the owner uses.** Loaded on demand for `.agda` and `.lagda` files. All of agda2-mode's own
`C-c` keys (load, goals, give, refine, case split, auto, context, type at point, normalise),
`gd` in normal state for go-to-definition, the Agda input method (also in agent-review's comment
composer), the `*Agda information*` buffer shown in a window 80 columns wide on the right, and
the highlighting faces remapped onto the theme's font-lock faces (about 18 faces) on every theme
change.

**Primitive surface.** 5,488 lines in nine files: `agda2-mode.el` 2,523, `agda-input.el` 1,599,
`agda2-highlight.el` 623, `annotation.el` 323, `eri.el` 213 (indentation), the rest small. No
dependencies beyond Emacs.
- One pipe process (`process-connection-type` nil) running `agda --interaction`, a filter that
  splits output into lines and a queue of commands. Requests are one line each (`IOTCM` and a
  command); replies are Lisp forms naming one of about fifteen response functions, which the mode
  checks against a whitelist and applies.
- Highlighting is applied as text properties (`face` or `font-lock-face`, plus `annotation-goto`
  for definition sites) from ranges Agda sends; goals are overlays (one `make-overlay` site) that
  must move with edits.
- The input method is a quail package built at load time from about a thousand translation
  entries (`\to` to →), with a `\` prefix and candidate cycling.
- Syntax table for comments and brackets, `display-buffer-alist` for the information window,
  `annotation-goto` for jumps across files.

**Verdict: port natively. Medium job, about 1,500 to 2,500 lines.** Agda also speaks
`--interaction-json`, a protocol meant for editors other than Emacs, so edom need not read
replies as Lisp at all. The Rust side needs: a process that is written to (stdin) and read line
by line; highlighting ranges applied as properties of the buffer; goals as ranges that move with
edits (the overlay-like primitive below); the information buffer in a right window. The control
Lisp holds the commands and the evil keys. The input method is a prefix trie and is worth its
own small module, since Lean's input and the agent-review composer want the same thing.

**elisp-lite share.** The translation table is plain data. Rather than copy it, edom can read it
at run time from the Agda installed on the machine (its location comes from
`agda --emacs-mode locate`), by evaluating `agda-input.el`'s table definitions with elisp-lite
and handing the pairs to the native trie. That is the one place elisp-lite earns its keep here,
and needs nothing it lacks beyond `defcustom` with `:set` treated as `defvar`. Running
agda2-mode itself on elisp-lite would need processes, filters, overlays, buffer-local variables,
syntax tables, quail and `display-buffer`: not worth it for a mode this size.

## helia

**What the owner uses.** `helia-mode` for `.hel` files (derived from `typst-ts-mode` when the
grammar is there), `helia-sync` enabled on visiting a synced tree, and about forty commands on
`SPC r`: find or create (`r f`), new, capture, insert link or transclusion, append, daily,
todo-here, agenda, nine queries (`r q`), a Datalog query (`r q q`), go to definition (`r d`,
`gd` through xref), backlinks, preview inline and in the browser, sync, add tag, toggle unlisted,
and `r S` to start, stop, restart and query `helia serve` and build. `helia-notes-list-mode` and
`helia-view-mode` bring their own evil keys (`RET`, `t`, `gr`, `gt`, `ft`/`fs`, `o`, `p`, `q`,
`C-o`/`H`/`L` history). `*helia serve*` is kept out of the workspace buffer lists.

**Primitive surface.** 5,305 lines in seventeen files (`helia.el` 675, `helia-preview.el` 751,
`helia-notes.el` 707, `helia-view.el` 414, `helia-daemon.el` 322, `helia-xref.el` 321, the rest
under 340). No dependencies beyond Emacs; `typst-ts-mode` optional.
- The daemon is reached over a Unix socket (`make-network-process` with `:family 'local`),
  newline-framed JSON (`json-serialize`, `json-parse-string`), about thirty methods
  (`entry.get`, `entry.create`, `query.run`, `entries.list`, `entry.backlinks`,
  `render.fragments`, `clock.*`, `todos.archive` and so on). Without a daemon it falls back to the
  CLI through `call-process`. `helia serve` and the sync script run as `start-process`.
- `helia-sync` and auto-preview watch edits (`after-change-functions`) and send them, debounced on
  idle timers.
- Inline preview puts SVG images, rendered by the daemon, in overlays' `display` property; bullets
  use `display` text properties; `helia-fill` asks tree-sitter for the node at point.
- Two `tabulated-list-mode` buffers (lists, query rows), a `special-mode` reader, minibuffer reads
  with completion (35 sites), xref.

**Verdict: port natively, first. Small to medium, about 1,200 to 2,000 lines of control Lisp**
plus core primitives that others need anyway. It is the owner's own 0BSD code, so its design can
be followed closely, and almost all of its behaviour is in the daemon: the Emacs side is a client
of a JSON protocol. Needs: a Unix-socket client usable from the control Lisp (JSON in and out),
the process primitive for the CLI fallback and `helia serve`, change notifications to Lisp
(protocol hooks exist, version 2), the minibuffer with completion (have), a list view and a
read-only view buffer. Inline SVG preview waits until the engine can place an image in a text
leaf; it is the one part that is genuinely display work. Typst highlighting comes with the syntax
highlighting work (`porting.md` row 8).

**elisp-lite.** Possible in principle (small, no EIEIO), but it would need sockets, processes,
filters, timers, overlays, `display` properties, tabulated-list and xref, which is the same work
as the native port with an extra layer in the way. Not recommended.

## magit

**What the owner uses.** `SPC g g` (`magit-status`), autoloaded `magit-blame`, `magit-log`,
`magit-diff`; `<escape>` to bury the status and revision buffers and to leave a transient;
forge for `forge-pull` and `forge-create-pullreq`; evil-collection's magit and forge keys. The
owner is moving to jj (`porting.md` row 7), so magit's use is shrinking.

**Primitive surface.** magit 36,492 lines in 48 files, with 465 commands and 51 transient
prefixes; then magit-section 2,393, transient 5,104, with-editor about 1,200, llama, cond-let and
compat (about 6,500). Forge adds closql, emacsql (SQLite), ghub and a GitHub API client.
- Git runs synchronously through `process-file` behind magit's wrappers (423 call sites) to
  build every buffer, and asynchronously for long commands, on a pty by default.
- Committing and interactive rebase use with-editor: `GIT_EDITOR` points at `emacsclient`, so it
  depends on the Emacs server.
- Buffers are trees of sections: text with properties, overlays for highlighting the current
  section and hunk, invisibility for folding.
- transient is built on EIEIO classes (368 sites), with persistent per-command argument history.
- 288 regexp sites, mostly washing git's output.

**Verdict: port natively, as a small porcelain, and only what jj does not cover. Medium job if
kept to status, stage and unstage of files and hunks, commit, log, diff, blame, push and fetch:
about 2,000 to 3,000 lines** on two shared pieces (a section tree and a menu, below). Commit
messages open in an edom buffer directly, so nothing like emacsclient is needed. Forge is not
worth porting: `gh pr create` and `gh pr checkout` in a terminal do what the owner uses it for.
elisp-lite would need EIEIO, generic functions, overlays, markers, buffer-local variables,
processes with ptys, advice and an Emacs server before magit could load: years, not months.

## majutsu

**What the owner uses.** `SPC g j` (log), `SPC g J` (dispatch); majutsu-evil's own keys
(`C-j`/`C-k` and `]`/`[` between sections, the dispatch keys); the config adds `TAB`,
`<backtab>`, `zo` `zc` `za` `zR` `zM` for section folding, magit's habits for `f`/`F` fetch and `P`
push, `i` for a gitignore command of its own (majutsu has none), and `A` for agent-review on a
change. `C-j`/`C-k` move to `C-n`/`C-p` under the owner's window keys; chunk movement in
`majutsu-annotate` is used.

**Primitive surface.** 0.6.0, 27,332 lines in 53 files (23,522 non-blank without the autoloads file), 224
commands, 37 transient prefixes. It requires magit-section, transient, with-editor and pieces of
magit itself (magit-diff, magit-process, magit-files, git-commit), plus consult and plz; so in
practice majutsu needs most of magit loaded. jj runs through its own wrappers (164 sites) with
templates (`-T`) that `majutsu-template.el` (2,518 lines) builds from a small Lisp DSL; output is
parsed with regexps (141 sites) and drawn as sections with 115 overlay sites, the most of any
package here.

**Verdict: port natively, the main version-control porcelain. Medium to large; about 2,500 to
4,000 lines for what the owner uses** (log with the graph, show and diff of a change, describe,
new, edit, squash, split, rebase, abandon, bookmarks, git fetch and push, annotate). jj 0.46 is
installed: its templates can print one JSON object per change, which removes most of majutsu's
parsing. It shares the section tree and the menu with the magit porcelain, so the two together
cost less than the sum. Not an elisp-lite candidate for the reasons given under magit.

## Language servers: eglot and lsp-mode

**What the owner uses.** eglot for Typst (`tinymist`, or `typst-lsp` as an alternative), started
only when a server is on `exec-path`, which direnv sets per project; completion through
`eglot-capf` with orderless; diagnostics through flymake (`M-g f` is `consult-flymake`);
definitions through xref (`gd`). lsp-mode is loaded only because `lean4-mode` (a local checkout,
1,782 lines) is written against it, with flycheck for its diagnostics and an infoview built on
magit-section that asks Lean for goals with its own requests (`$/lean/plainGoal` and the like).
There are no LSP keys on the leader.

**Primitive surface.** eglot 4,192 lines plus jsonrpc 1,180; lsp-mode 10,885 lines in its two core
files, 39,619 with its 145 client files, plus dash, f, ht, spinner, lv and markdown-mode.
- One pipe process per server, JSON-RPC framed with `Content-Length` headers, a filter that
  reassembles messages, request ids with callbacks, timers for debouncing and timeouts.
- Document sync from change hooks (lsp-mode: 16 `after-change-functions`/`before-change-functions`
  sites), positions translated between UTF-16 columns and buffer positions.
- `file-notify` for watched files; xref, eldoc, flymake or flycheck, completion-at-point, imenu,
  code actions, overlays for diagnostics and inlay hints; eglot uses `cl-defgeneric` and EIEIO
  (51 sites) for its server classes.

**Verdict: a native LSP client in Rust, neither package ported. Medium to large job, about
2,500 to 4,000 lines** for one server per project and language: stdio transport, JSON-RPC,
incremental sync, diagnostics (shown as ranges and in a picker, replacing `consult-flymake`),
completion in the minibuffer-style popup, definition, hover, rename, formatting. JSON lives in
Rust, off the editor thread, and never in Racket (keep the Lisp off the hot path). tinymist first
(Typst, and so helia entries once `helia-mode`'s parent is Typst), then Lean, whose infoview is a
section buffer with its own requests and comes after the section tree. The client takes its
environment from direnv per project (`porting.md` row 10), as the owner's eglot does. Running
eglot on elisp-lite would need processes, filters, timers, EIEIO and generic functions, file
watches, overlays and buffer-local variables, and would put JSON work in Racket: rejected.

## evil-collection pieces

**What the owner uses.** `evil-collection-init` for exactly `magit`, `forge`, `ediff` and `dired`.
dired is done in edom (`../design/decisions/dired.md`).

**Primitive surface.** Data, mostly. `evil-collection-magit.el` (709 lines) puts magit buffers in
normal state and moves about forty keys: `j`/`k` lines, `C-j`/`C-k` and `gj`/`gk`, `]`/`[` between
sections, `gr`/`gR` refresh, `x` discard, `X` untrack, `-` and `_` revert, `p` push, `o`/`O`
reset, `|` git command, `'` submodule, `"` subtree, `=` less context, `S-SPC`/`S-DEL` scroll the
diff, `q` bury, `/` `n` `N` search, `:` ex; it rewrites keys inside transient menus to match.
forge (113 lines) and ediff (205) are similar tables; the framework file is 1,042 lines.

**Verdict: no port as such.** Each table becomes the evil keymap of the native buffer it belongs
to, as was done for dired. The magit table goes with the magit porcelain and shapes majutsu's
too. ediff is used only by way of majutsu's and magit's ediff commands; a three-way merge view
is a separate, later question and jj's own resolve tools run in a terminal meanwhile. forge's
keys go with forge (not planned).

## What edom needs that more than one package uses

| Primitive | agda2 | helia | majutsu | magit | LSP | Status in edom |
|---|---|---|---|---|---|---|
| Process: write to stdin, read lines or frames, environment, exit, off the editor thread, under a grant | yes | yes | yes | yes | yes | read-only output exists (`core/src/process.rs`), used by the pickers |
| Process access from the control Lisp | yes | yes | yes | yes | | missing |
| Unix-socket client with JSON framing | | yes | | | | have (`core/src/net.rs`: JSON-RPC connections and one-line exchanges, HEL-0002) |
| Text properties in real buffers, as faces | yes | yes | yes | yes | yes | have (`core/src/props.rs`, `set-prop` in the protocol) |
| Ranges that move with edits (overlay-like): goals, diagnostics, sections | yes | yes | yes | yes | yes | missing |
| Change notifications to Lisp, debounced | | yes | | | yes (in Rust) | hooks exist (protocol 2) |
| Section tree: fold, move between siblings, act on the section at point | | | yes | yes | Lean infoview | missing |
| Menu with options and arguments (a transient of edom's own on the which-key panel) | | | yes | yes | | which-key panel exists |
| Read-only generated buffers with their own evil keymap | yes | yes | yes | yes | | have (dired, undo tree) |
| Window placement rules (right, 80 columns) | yes | | yes | yes | | windows exist; no rules |
| Input method by prefix trie | yes | | | | Lean | missing |
| Images in a text leaf | | preview | | | | missing |
| Syntax highlighting (tree-sitter or rules) | | Typst | | | | missing (`porting.md` row 8) |
| Per-project environment (direnv) | yes | | yes | yes | yes | missing (`porting.md` row 10) |

## What "running packages" took neomacs

From neomacs's own documents (`docs/ARCHITECTURE.md`, `docs/elisp-core-analysis.md`,
`docs/ongoing-tasks.md`), as a measure of what loading these packages unchanged would mean. Its
claims of coverage are its own and were not checked.

- **Approach.** A hard fork that keeps GNU Emacs's whole Lisp library (synced to 31.1) and
  rewrites the C core in Rust, about 300,000 lines, with GNU Emacs as the oracle: test suites
  diff the two, and Doom Emacs is the daily configuration. It reports about 95% of the oracle
  suites passing.
- **The size of the surface.** 1,909 primitives defined in C, 2,336 interned symbols, more than 82
  ordered initialisation functions; a bytecode VM of about 168 opcodes; a binding stack with
  twelve kinds of entry (buffer-local `let` among them); GC roots in every subsystem; a portable
  dump. The evaluator, symbol values and buffers are described as mutually entangled
  (buffer-local bindings live on the binding stack).
- **Checklist of subsystems it had to reimplement**, grouped as its source tree groups them:
  - runtime: evaluator, bytecode VM, values and symbols with buffer-local and forwarded
    variables, non-local exits, GC, dump;
  - lisp: reader, loader and autoload, printer, primitives;
  - text: characters, coding systems and charsets, syntax tables, the Emacs regexp engine and
    search (which read syntax tables), text properties on intervals, case tables, categories,
    char-tables;
  - editing: buffers, markers, undo, modes, overlays;
  - commands: keymaps, the command loop (`call-interactively`, `command-execute`, recent keys),
    the minibuffer;
  - system: file I/O, processes (64 primitives) and synchronous calls, timers, time, networking;
  - display: windows, frames, redisplay, faces, fonts, images, terminals;
  - formats: JSON, XML;
  - and the Lisp libraries that must load first: cl-lib, gv, seq, nadvice, cl-generic.

None of magit, majutsu, eglot or lsp-mode loads without most of that list; agda2-mode and helia
need about a third of it. This is why decision 0018 keeps the packages as references and ports
behaviour.

## Plan, in order

1. **Process primitive, second step.** Write to a child, read it as lines or as framed messages,
   set its environment and directory, report its exit, all off the editor thread and behind
   `ProcessAccess::check`; expose it to the control Lisp through the protocol (a version 4
   change). Add a Unix-socket client beside it in `net.rs`. Every package below needs this.
2. **Ranges that move with edits**, drawn with a face and able to carry a value (the role overlays
   play). Agda goals, LSP diagnostics, section highlighting and helia's previews use them.
3. **helia** (done in Rust instead, HEL-0001) against the daemon socket and the CLI fallback: the `SPC r`
   commands, the list and view buffers with their evil keys, sync on edits. Inline SVG preview
   later, with images in text.
4. **Agda** over `--interaction-json`: load, goals, give, refine, case split, auto, context, the
   information window on the right, highlighting from Agda's ranges mapped onto the theme, `gd`.
   The input method as a native trie, its table read at run time from the installed Agda with
   elisp-lite.
5. **LSP client in Rust**: tinymist first, with diagnostics in a picker, completion, definition,
   hover; then Lean, after step 6 for its infoview.
6. **Section tree and menu** (an edom transient), then **majutsu's commands** the owner uses,
   with jj's JSON templates and the owner's keys.
7. **A small git porcelain** (status, stage, commit, log, diff, blame, push, fetch), with
   evil-collection-magit's keys, only if git work remains after the move to jj. Forge stays
   `gh` in a terminal.

elisp-lite stays as decision 0016 left it; the only use found for it here is reading the Agda
input table from the user's installation.

## Packages from elsewhere: use-package

Packages that are not built into edom are fetched with `use-package` (decision 0065;
`docs/reference/lisp-api.md`, Packages, for the declaration and what an author publishes):

- **Kinds.** A `#lang control` package (`NAME.rkt` or `main.rkt` at the repository's root),
  or an unmodified Elisp library (`NAME.el`) for elisp-lite. Native packages stay compiled in.
- **Where.** `~/Library/Application Support/edom/packages/NAME/COMMIT/`, beside a bare clone
  `NAME/git`, and `packages.lock`. Nothing is written into `~/.edom` or `~/dotfiles`.
- **Reproducible.** The lock records source, pin, commit and content hash; while the
  declaration keeps its source and pin, every start has exactly that commit, checked by its
  hash. Updating is explicit (`package-update`, `package-update-all`) and reversible
  (`package-rollback`).
- **Trusted.** Nothing of a package runs until the owner trusts its content hash, in a
  question only a typed key answers; new content (an update) is asked about again. The
  trust is a grant (`list-grants`, `revoke-grant`).
- **Held to its grants.** The kinds of grant it declares (`network`, `processes`, `files`) are
  all it may ever ask for; exact grants (`(process "git")`) come with the trust.
- **Lazy.** With `#:commands`, `#:modes`, `#:hook` or `#:bind` it loads at first use, as
  lazy.nvim's `cmd`, `event`, `ft` and `keys` and use-package's `:commands`, `:hook` and
  `:bind` do; `#:after` holds it for other packages (decisions 0080, 0081).
- **Dependencies.** Its manifest's `#:depends`, read as text, names packages with versions
  and sources; they are fetched, trusted in the same question, loaded first; cycles and old
  versions are refused (decision 0083).
- **Dependable fetches.** git is stopped after `package-fetch-timeout`; steps show in the echo
  area; a failed update leaves what was there (decision 0084).
- **Local.** `#:load-path` uses a directory as it is, trusted by its content hash.

| Emacs / lazy.nvim | edom |
|---|---|
| `(use-package foo :vc (:url ...) :pin ...)`, `{ "someone/foo", tag = ... }` | `(use-package foo #:source "github:someone/foo" #:pin "v1.2")` |
| `:load-path`, `dir =` | `#:load-path "~/src/foo"` |
| `:commands`, `cmd =` | `#:commands`, `#:modes` |
| `:hook`, `event =` | `#:hook (prog-mode (text-mode . foo-mode))` |
| `:bind`, `:bind*`, `keys =` | `#:bind (("C-c f" . foo-do) :map foo-mode-map ...)`, `#:bind*`; `[remap cmd]`, `:prefix-map`, `:prefix`, `:menu-name` |
| `:bind-keymap`, `:bind-keymap*` | `#:bind-keymap ("C-c p" . foo-command-map)`, `#:bind-keymap*` |
| `:after`, `dependencies =` (load order) | `#:after (bar)`, `(:all ...)`, `(:any ...)` |
| `:init`, `init =` / `:config`, `config =` | `#:init ...`, `#:config ...` |
| `Package-Requires:`, `dependencies =` | `define-package #:depends ((bar "1.2" #:source ...))`; an Elisp library's `Package-Requires:` through `package-recipes` |
| `:custom`, `opts =` | `#:custom` |
| `:disabled`, `enabled = false` | `#:disabled #t` |
| `lazy-lock.json`, `:Lazy restore` | `packages.lock`, `package-rollback` |
| `package-install`, `package-delete`, `package-autoremove`, `package-update(-all)` | the same names |

- **Progress.** A fetch shows in the mode line's job segment; `C-g` right after the
  command that started it, or `M-x progress-cancel`, stops it (decision 0102).
- **Elisp dependencies.** A fetched Elisp library's `Package-Requires:` are fetched with
  it from `package-recipes`; what elisp-lite has built in is left out (decision 0104).

Not done: `:demand`, `:defer N`, `:ensure` (every declared package is ensured),
`:if`/`:when` (use Racket's `when`), signed tags, fetching several packages over one
connection, recipes looked up in MELPA.

## Writing a native package

`docs/guide/06-native-package.md` walks through a small one, `tally`
(`packages/api/tests/guide/`), with its tests; this section is the reference.

A native package is a crate under `packages/` over the package API, `edom-api`
(`packages/api`; decisions 0039, 0059, 0090, 0091). It has the seven concepts of the
control Lisp (`docs/reference/lisp-api.md`) under the same names: package, command, setting,
variable (Lisp only), keys, hook and mode.

**The API is `edom_api::Ed`.** The core lends one to everything a package hands it: a
command's handler, an event's handler, a service, a prompt's answer, a mode's state, a
menu group's condition, `enable`, `disable` and `on_set`. `&mut Ed` may change the editor;
`&Ed` only reads it. Its methods are all a package may do, one documented `impl` block per
concept (`packages/api/src/ed/`):

| Concept | Methods (some) |
|---|---|
| the package | `package_state`, `set_package_state`, `package_enabled`, `packages` |
| commands | `define_command`, `advise_command`, `command`, `run_command_with_args`, `where_is` |
| settings | `setting::<T>`, `setting_value`, `setting_spec`, `set_setting` (core names and `pkg/name`) |
| keys | `keys(layer, &[(key, command)])` (`"<remap> <cmd>"` too), `unbind_key`, `bind_keymap`, `command_remapping`, `define_layer`, `set_layer_enabled_in`, evil's states |
| hooks and services | `add_hook::<event::E>`, `provide::<service::S>`, `event`, `hook_functions` |
| modes | `define_mode`, `define_major_mode`, `set_major_mode`, `mode_on`, `major_mode`, `derived_mode_p` |
| buffers | `buffer`, `buffers`, `create_buffer`, `draw_buffer`, `set_drawn_point`, `switch_to_buffer` |
| text | `apply_ops`, `edit`, `set_point`, ranges, the kill ring, journals, input methods |
| files and projects | `visit_file`, `save_buffer`, `project_root`, project environments, trust |
| windows | `split_window`, `select_window`, `set_popup`, workspaces, faces |
| prompts and messages | `prompt`, `confirm`, `pick_places`, transients, `set_message` |
| processes | `start_process_to`, `process_send`, `process_forget`, `background_waker`, `make_progress_reporter`, `cancel_progress` |
| the web | `browse`, `web_open`, `web_capture_pdf`, profiles |
| capabilities | `files`, `net_access`, `process_access`, `secrets`, `may_run` |

The core's `Editor` is not in the facade, and nothing in the facade hands one out, so the
compiler holds the boundary. Front ends and tests, which hold the editor, register
packages with `edom_api::host::register` and call a package's own interface with
`editor.api()` (or `editor.view()` to read).

1. **The crate.** `packages/NAME/Cargo.toml` depends on `edom-api` and `edom-protocol`
   (and on the crates of packages it uses, which its manifest then `depends` on), never on
   `edom-core`; its tests may use the core and `edom-packages`. Copy `packages/wgrep`'s.
   `packages/api/tests/facade.rs` fails on a dependency on the core, on `edom_api::host`
   in a package, and on `allow(private_interfaces)`: split an extension trait into a
   public one and a `pub(crate)` one instead (bookmarks' `BookmarkCommands` and
   `BookmarkCommandsInternal`). A package's extension traits are implemented for
   `Ed<'_>`: `impl Helia for Ed<'_> { .. }`.
2. **The package**: an `edom_api::package::NativePackage` of a manifest, `enable`, and
   optionally `disable` and `on_set`, each a function of `&mut Ed`. The manifest says its
   name, version, summary, the programs, hosts and paths it reaches, its settings and the
   packages it depends on. Everything `enable` registers (commands, layers, keys, hooks,
   services, modes, state) is recorded against the package and taken back when it is
   disabled; keys it unbinds are bound again.
   **Programs** (decision 0101): the package runs, as its own principal
   (`Principal::Core(NAME)`, never another's, never `std::process`), the manifest's
   `programs` (by file name) and `program_paths`, which registering it grants, and what its
   settings of kind `SettingKind::Program` name as the owner set them
   (`.programs_for(&["lsp"])` lends one to another package). A package cannot name a
   program itself: `set_setting` refuses a `Program` setting, and a fetched Lisp package's
   `setopt` of one is refused too. Make anything configurable that names a program a
   `Program` setting; `ed.may_run(NAME, program)` asks.
3. **Commands**, with the builder:

   ```rust
   ed.define_command(
       Command::new("my-thing", Effect::Reversible, "Do my thing.", here!())
           .keys(&[(GLOBAL_LAYER, "C-c m")])
           .run(|ed, inv| my_thing(ed, inv.buffer)),
   );
   ```

   The effect class is the same as Lisp's: `Pure`, `Local`, `Reversible`, `External`.
   `ed.advise_command(name, |ed, inv, run| ..)` wraps a native command as Emacs's
   `:around` advice.
4. **Settings** are `SettingSpec::new(name, kind, default, doc)` in the manifest (`.local()`
   for a buffer's own), set with `(setopt NAME/key value)` or `ed.set_setting("NAME/key",
   value)` and read when used with `ed.setting::<T>("NAME/key")`; the core's settings by
   the same functions. `on_set` only does what must happen at once (a file read, a thread
   started); the package keeps no copy (decision 0054).
5. **Keys** beyond a command's own: `ed.define_layer(layer, precedence)` and
   `ed.keys(layer, &[(key, command), ..])`, Emacs's `keymap-set`; `"<remap> <kill-line>"`
   as the key remaps a command where the layer applies; `ed.unbind_key(layer, key)` is
   `keymap-unset`; `ed.bind_keymap(layer, "C-c p", "my-prefix-map")` binds a key to a layer
   enabled nowhere, a prefix map (decision 0100). Evil's layers exist in every editor, so a
   package binds its evil keys in `enable`.
6. **Long jobs** (decision 0102): `let r = ed.make_progress_reporter("Indexing", Some((0,
   n)))` shows in the mode line; `r.update(i)` from the job's thread, `r.done()` (or drop
   it) at the end. Hand `r.token()` to the job: check `is_cancelled()` between steps and
   `let _stop = token.on_cancel(move || child.kill())` while waiting on a child. `C-g`
   right after the command that started it, a remote `cancel` of its request and
   `progress-cancel` cancel it.
7. **Hooks**: `ed.add_hook::<event::AfterSave>(|ed, buffer| ...)` for an event many hear;
   `ed.provide::<service::VcHead>(|ed, buffer| ...)` to answer a question the core asks
   (decision 0056). Each event's and service's `Hook::Function` or `Provide::Function`
   says what the function is called with; a service is lent `&Ed`.
8. **Modes**: `ed.define_mode(Mode::new("my-mode", "Doc.", here!()).lighter(" My"))?` makes
   the command, the setting, `my-mode-hook` and the `describe-mode` entry (decision 0057);
   `.buffer_state(get, set)` when the package keeps whether it is on.
9. **State**: `ed.set_package_state(MyState::default())` in `enable`, read with
   `package_state::<MyState>()`; it goes when the package is disabled. A buffer the
   package draws itself (a listing, a log) changes with `ed.draw_buffer(buffer, |b| ..)`,
   outside the undo log; text the owner edits goes through `apply_ops` or `edit`.
10. **The list**: add the crate to the workspace and to `packages/builtin` (after the packages
   it depends on). `PACKAGE_API_VERSION` (13) is the facade's version a manifest is checked
   against; raise it when a change to `packages/api` breaks packages.
