# The package model

Status: design, 2026-11-28 (decision 0177). §6 is built (S1 to S6 and S13 by decision
0179, S7 to S12, `hack-local-variables` and `shr` by decision 0180), and so is §7's step 3
(decision 0180), and step 4, the split (decision 0182: every package in
`~/edom-packages/edom-NAME`, the owner's app from `~/edom-packages/dist`), and step 5, the
catalogue (decision 0183: its queries, operations of a batch and `Ed`, model D3 says what
is not in it yet), and step 6, functions and return values (decision 0184: function cells,
calls by name, protocol 26; model D4 says what is not built yet), steps 7 and 8 (decisions
0185, 0186), step 9, one manifest (decision 0187; model D7), and step 10, the Lisp host
through the generated layer (decision 0189; model R87, D8), step 12 (decision 0191), step
13 measured (decision 0192), and step 14, other runtimes (decision 0193:
`edom-package.sexp`'s `#:runtime (program FILE ARG ...)`, `api-info`, protocol 29); step 11
is done package by package, and step 15 is not built yet. The rules are in
[`spec/packages/model.md`](../spec/packages/model.md); the inputs were the package API
review and the package thinning audit of the same day, decisions 0039, 0041, 0090, 0148,
C-22 and SEC-0166 to SEC-0174.

## 0. The goal, and what is wrong today

The owner's goal: a package may be written in Rust, the control Lisp, Elisp, Scheme or
anything else, and every package is controlled through one Lisp API, as Emacs controls any
package. A package that fronts a tool is thin and preferably Lisp. Real Emacs packages run
as packages under elisp-lite. No bloat and no duplicated work. Every package lives in a
repository of its own; the edom repository holds the core, the package API and the
mechanism that assembles them (§8).

Today edom has one registry (enable, disable, list, settings by name) and one principal
model, but three package APIs written separately against `Editor`:

- `edom_api::Ed`: 236 methods, Rust, in-process, not confined.
- The s-expression protocol: 36 message kinds and 30 query kinds, Racket only, confined
  by connection.
- elisp-lite's own Emacs world, which reaches the core only through `runtime/api.rkt`.

Lisp can configure a Rust package but cannot program against one: there are no exported
functions, no return values, no package hooks Lisp can hear, and no services from Lisp.
Elisp's modes, keymaps (other than `global-map`), hooks and faces stay inside elisp-lite.
And every package rebuilds the same machinery (jobs, bounded runs, process buffers,
next-error, tables, sections), about 3k lines in all.

The design has six parts:

1. one **catalogue** of the core's operations, from which every binding is generated (§1);
2. one **export registry**, Emacs's obarray with owners, through which every package's
   functions, hooks, settings, commands, modes, keymaps, faces and services are named,
   called and advised (§2);
3. one **manifest** for every language (§3);
4. Elisp's objects as **core objects** (§4);
5. **runtimes** as places code runs, each with what it may call (§5);
6. **shared machinery** in the API, so packages stay thin (§6).

Then the packages leave this repository (§8), and the migration orders it all (§7).

## 1. The catalogue

### 1.1 Format: a file of s-expressions in the protocol's own subset

The catalogue is a set of files, `api/catalogue/GROUP.sexp` (one per group: `text`,
`buffers`, `commands`, `settings`, `keys`, `hooks`, `modes`, `files`, `windows`,
`prompts`, `processes`, `net`, `registry`, ...). Each file holds `operation` forms written
in the protocol's s-expression subset (`docs/reference/protocol.md` §3) plus `;` comments.

Why this format and not the other two:

- **A Rust declarative macro** generates Rust and nothing else. The Racket stubs, the
  Elisp primitives, the docs and WIT would have to be extracted by parsing Rust macro
  input. The thinning audit also found that forwarding macros hurt rustdoc and grep.
- **Racket s-expressions read by Racket** would make the Rust build depend on Racket, or
  make the generator a Racket program that the Rust side cannot run in `cargo test`.
- **The protocol's subset** is read natively by both sides already: Racket's `read`, and
  `edom_protocol::Sexp::parse` in Rust. It needs one small change, `;` comments in
  `Sexp::parse`, which the thinning audit (S14) wants for bookmark's reader anyway. No new
  dependency, no new language, and the catalogue looks like the messages it defines.

The generator is a small Rust crate in the workspace, `tools/catalogue` (`edom-catalogue`),
over `edom-protocol`. `cargo run -p edom-catalogue` writes the generated files; they are
committed, so rustdoc, grep and review see real code. A test,
`edom-catalogue::generated_files_are_current`, fails when a committed file differs from
what the catalogue gives. There is no `build.rs` and no file generated into `OUT_DIR`.

### 1.2 What an operation says

| Field | Meaning |
|---|---|
| `operation NAME` | Emacs's name where Emacs has one (decision 0059); else an edom name in the same style |
| `doc` | the docstring `describe-function` shows |
| `group` | the catalogue file and the `impl` block of `Ed` it goes in |
| `args`, `keys` | positional arguments and optional ones, each `(NAME TYPE)` |
| `returns` | the type of the value |
| `effect` | `pure`, `local`, `reversible`, `external`, or `(at-most caller)` |
| `decide` | the `RequestKind` that `Editor::decide` checks (SEC-0171); `none` for reads every principal may make |
| `answer` | `sync` or `async` (§2.4) |
| `wire` | `query`, `op` (one item of an `ops` batch), `request`, `notification`, or `none` (Rust only) |
| `rust` | `(forward "method")`: the generated `Ed` method forwards to the core; `(hand "ed/FILE.rs")`: written by hand, and the generator checks it exists with the catalogue's signature |
| `elisp`, `control` | how the stub differs from the default (Emacs's plist arguments, another name) |
| `bindings` | `all` (the default), or a list with a `reason` for each binding left out |
| `since`, `changed` | the API version it came in and each version that changed it |

Types: `int`, `bool`, `string`, `symbol`, `value`, `nil`, `position` (0-based on the wire
and in Rust; the Lisp stubs add 1), `buffer`, `node`, `path`, `program`, `size`,
`process`, `function` (a registry name or a callable handle), `(list-of T)`, `(rest T)`,
`(or T ...)`, `(record (NAME T) ...)`. The setting types of `define-setting` are these.

### 1.3 Four real operations

```scheme
;; api/catalogue/text.sexp

(operation buffer-substring
  (doc "The text of the current buffer from START to END, without its properties.")
  (group text)
  (args (start position) (end position))
  (returns string)
  (effect pure)
  (decide query)                       ; RequestKind::Query: a page's text needs a grant
  (answer sync)
  (wire query)                         ; (query (id N) (buffer B) (get buffer-substring S E))
  (rust (forward "buffer_substring"))
  (since 1))

(operation insert
  (doc "Insert STRINGS at point; point moves past them.")
  (group text)
  (args (strings (rest string)))
  (returns nil)
  (effect reversible)
  (decide batch)                       ; RequestKind::Batch
  (answer sync)
  (wire op)                            ; one (insert POS TEXT) of an ops batch
  (rust (forward "insert"))
  (since 1))

;; api/catalogue/commands.sexp

(operation run-command
  (doc "Run COMMAND with ARGS as M-x runs it, in BUFFER, and return its value.")
  (group commands)
  (args (command symbol) (args (rest value)))
  (keys (prefix-arg (or int nil)) (buffer (or buffer nil)) (original bool))
  (returns value)
  (effect (at-most caller))            ; protocol §8: no stronger than the caller's class
  (decide run-command)                 ; RunNative or RunLisp, by the command's home
  (answer async)                       ; a Lisp command answers later
  (wire request)
  (rust (hand "ed/command.rs"))
  (since 3)
  (changed 26 "returns the command's value, not (REV PROMPT)"))

;; api/catalogue/processes.sexp

(operation make-process
  (doc "Start PROGRAM with ARGS for the asking package. FILTER hears its output, SENTINEL its end.")
  (group processes)
  (args (program program) (args (list-of string)))
  (keys (dir (or path nil)) (filter (or function nil)) (sentinel (or function nil))
        (limit (or size nil)))
  (returns process)
  (effect external)
  (decide start-program)               ; RequestKind::StartProgram, chain and grants (R83)
  (answer async)
  (wire request)                       ; process-start today
  (elisp (plist name command buffer filter sentinel))   ; Emacs's :name :command ... form
  (rust (hand "ed/process.rs"))
  (since 4))
```

### 1.4 What is generated

| Output | File | What |
|---|---|---|
| Rust binding | `packages/api/src/ed/gen/*.rs`, `packages/api/src/dispatch/gen.rs` | the `(forward ..)` methods of `Ed`, one `impl` block per group; `CATALOGUE: &[OpInfo]`; the request types every out-of-process runtime's requests go through, served by `edom_api::host::dispatch` (built by decision 0189 as typed request types, one per `(dispatch ..)` binding, not `dispatch(ed, name, args)`: the wire decoder has typed them already) |
| Protocol | `protocol/src/gen/ops.rs` | the `Query` and request variants of the operations whose `wire` is not `none`, with their encoders and decoders |
| Racket wire | `lisp/runtime/gen/ops.rkt` | the encoders and decoders of the same messages |
| Control Lisp stubs | `lisp/control/gen/api.rkt` | one function per operation, with a contract made from the types and the 1-based positions; `main.rkt` provides them |
| Elisp primitives | `lisp/elisp-lite/gen/primitives.rkt` | the same, by Emacs's calling convention (`elisp` field), for elisp-lite's prelude |
| Docs | `docs/reference/api.md` | the reference, by group; `describe-function` reads `CATALOGUE` at run time |
| Wasm (later) | `api/edom.wit` | the WIT world (§5.5) |

`protocol.md` keeps what is not an operation: transport, framing, the subset, conventions,
the handshake, effect classes, budgets, key syntax and error kinds. Its message list
becomes a generated section. The catalogue is the source of truth for operations;
`protocol.md` stays the source of truth for everything else. (the project brief's sentence that
`protocol.md` is authoritative needs this qualification when step 5 lands.)

A conformance test replaces the operation half of `packages/api/tests/facade.rs`: every
public `Ed` method is generated or named by an operation's `(hand ..)`, every operation
exists in every binding its `bindings` field lists, and each binding left out has a
reason. The facade's other rules (no `edom_core` in a package, programs only as itself,
one facade per capability) stay, as a library that package repositories call (§8.4).

The catalogue holds the **core's** operations. Package exports are not in it: they are
data in the registry (§2), but their signatures use the catalogue's types, so the same
stubs, docs and checks serve them.

## 2. The export registry

### 2.1 What it is

The registry is Emacs's obarray, with an owner on every cell. A name (a symbol) has
cells, as an Emacs symbol does:

| Cell | Holds | Emacs |
|---|---|---|
| function | a function, a command (a function with an interactive spec and an effect class), a mode's function | the function cell |
| value | a setting, a buffer-local variable, a hook, a keymap, a mode's variable | the value cell |
| face | a face | the symbol's face |
| service | a question the core or a package asks (`annotate`, `save`, `revert`, ...) | (none) |
| segment, transient, input method | a mode-line segment, a transient menu, an input method | (none) |

Each cell records:

- **owner**: the principal that defined it: the core, a package, or an owner's init file;
- **home**: where its code runs: the core, a native package's closure, a runtime's
  connection (with the handle the runtime gave), or later a Wasm instance;
- **signature**: argument and return types in the catalogue's type language;
- **effect** (functions and commands), **answer** (`sync` or `async`), **callers**
  (`any` or `owner`), **doc** and **source**;
- **advice**: the pieces of advice on it, outermost first (§2.5).

What exists today becomes cells of it: `define_command`, `SettingSpec`, `Hook` and
`Provide` (0148), `Mode`, `define_layer`, `define_face`, `define_mode_line_segment`,
`define_transient` and `define_input_method`. New: **functions** and **hooks any language
can hear**. Disabling a package takes back every cell it owns, as R17 of the API spec
does now.

### 2.2 Names

- Names are Emacs's. A cell of the core has Emacs's name with no prefix
  (`buffer-substring`, `after-save-hook`).
- A package's cells are named `PACKAGE-...` or `PACKAGE--...` (internal, by Emacs's
  convention). A native package is `edom-NAME` (§8.7), so its own cells are
  `edom-NAME-...`. Besides those, it may define the names of the feature it provides,
  which its manifest lists (§8.7): `edom-magit` defines `magit-status` while it provides
  `magit`. A Rust or control Lisp package that defines a name outside these is refused.
- An Elisp package keeps the names it defines (dash's `-map`): elisp-lite cannot rename a
  real package. The first definer owns the name; a second package that defines it is
  refused and told whose it is.
- The owner may define or redefine any name from his init files, as in Emacs. His
  definition is recorded as his, describe-function says what it replaced, and disabling
  the package that defined the name first does not take his away.
- Keymaps are named by their Emacs symbols (`dired-mode-map`). Layer ids become private
  to the core (the review's step 4).

### 2.3 Calls between packages and languages

A call names a function cell: `(funcall 'magit-get-current-branch)` in Lisp,
`ed.call("magit-get-current-branch", args, then)` in Rust. The registry finds the home and
runs it there:

| Caller → callee's home | How |
|---|---|
| Rust → core or Rust | at once, on the editor's thread, through `Ed::call`; advice applies |
| Rust → a runtime | a request to that runtime; `then` runs on the editor's thread with the answer |
| a runtime → core or Rust | the request `call` (protocol 26); the core runs it on its thread and replies; the caller's thread waits for the reply, which is fine off the input path |
| a runtime → the same runtime | a direct call inside the runtime, through the runtime's mirror of the cell's advice (as control Lisp's top-level functions are advised now, 0077) |
| a runtime → another runtime | routed by the core, as `run-command` across runtimes is now (SEC-0170's routing); nested 8 deep at most, then `too-deep` |
| control Lisp ↔ elisp-lite | through the registry; control's `#%top` and elisp-lite's `symbol-function` fall back to it for names they do not define, so an approved Elisp library's functions are callable from the owner's control Lisp as `lisp-api.md` already claims |

A Rust package may still call another crate's Rust function directly. That call is not
through the registry and is not advised, as Emacs's C-to-C calls are not. A package author
chooses which of his functions are extension points by exporting them and calling them
through `Ed::call`.

A command is a function cell, so `run-command` returns the command's value. A native
command's value is what its handler returns (`Result<Value, WireError>` in place of
`Result<(), WireError>`).

### 2.4 Synchronous and asynchronous

Invariant 5 says input never blocks: no code on the editor's thread may wait for a
runtime. So every function cell, service and operation says how it answers:

- **`sync`**: answered before the call returns, on the editor's thread, within the frame
  budget. Only the core, native packages and (later) Wasm with fuel can implement or
  advise a `sync` cell.
- **`async`**: answered later. A caller on the editor's thread passes a continuation
  (`then`), which runs on the editor's thread with the value; it runs before `call`
  returns when every piece of the call is in-process. A caller in a runtime just waits in
  its own thread.
- **pushed** (services only): the provider does not answer when asked. It keeps its
  answers in the core ahead of time, and the core reads them synchronously.

Rules that follow:

- `Ed::call_sync(name, args) -> Result<Value, WireError>` works only on `sync` cells; on an
  `async` one it fails with `not-sync`.
- Lisp may call anything. Lisp may implement only `async` cells and pushed services.
- Lisp advice on a `sync` cell is refused, with a message that names the reason and says
  to advise the command that uses it instead. A package that wants Lisp to extend a
  function declares it `async`.
- A service the core asks while drawing or dispatching a key (`focus-layer`, `mode-name`,
  a mode-line segment's text, `hold-quit`) is `sync` or pushed. One the core can wait for
  without blocking input (`annotate`, `save`, `revert`, `open-directory`,
  `preview-place`) may be `async`: the core shows what it has (a candidate without its
  annotation, "Saving...") and draws again when the answer comes.

| Service | Answer from Lisp |
|---|---|
| `annotate` | async, cached per candidate and category; the prompt draws without it first |
| `save`, `revert`, `open-directory` | async: the command that asked waits as a background command (protocol §9) |
| `mode-name`, `buffer-icon`, `keep-in-session`, `default-directory` | pushed: set per buffer (`setq-local mode-name ..`) |
| a mode-line segment | pushed: `(mode-line-segment-set NAME BUFFER PIECES)`; the core draws the last pieces set |
| `focus-layer` | pushed: a keymap enabled in a set of major modes or buffers, as data |
| `url-candidates`, `url-keywords` | pushed: a list the package replaces when it changes |
| `hold-quit`, `questions` | pushed: a flag and a count |

### 2.5 Advice at the registry

Advice is kept on the function cell, not in the runtime of whoever added it.

- Every combinator of nadvice: `:around`, `:before`, `:after`, `:override`,
  `:before-while`, `:before-until`, `:after-while`, `:after-until`, `:filter-args`,
  `:filter-return`, with `depth` and `name` (decision 0077), for every language. Rust's
  `advise_command(name, around)` becomes `ed.advise(name, How, f, props)`.
- A call through the registry composes the advice and the original, whatever their homes.
  If any piece is out of process, the call is `async` (§2.4).
- So advice applies to Rust-to-Rust calls through `Ed::call` and `run_command`, which
  removes "not advised: a native command another native command calls inside the core"
  for every call made through the registry.
- describe-function lists the advice with each piece's owner and source.

### 2.6 Permissions on each export

Each registry action is a request that `Editor::decide` judges, under the chain rules of
SEC-0167. New `RequestKind`s: `CallFunction { name, owner }`, `Advise { name, owner }`,
`Redefine { name, owner }`, `RunHook { name, owner }`, `Subscribe { name }`,
`Provide { service }`.

- **Calling.** Any principal may call a cell whose `callers` is `any`. The callee's code
  runs in the caller's chain with the cell's owner added, so it is held to what every
  link may do (SEC-0167): a package cannot borrow magit's grants by calling magit's
  functions. The owner's own functions run for another principal only with a `function`
  grant, as his commands need a `command` grant (principals R61); an evaluating function
  never does. A cell with `callers owner` is called only in a chain with no link but the
  owner.
- **Advising and redefining.** The owner may advise or redefine any cell. A package may
  advise or redefine its own cells, and another's only with an `advise` grant naming the
  cell, which only the owner gives. Advice runs as its adder, added to the chain of the
  call it wraps.
- **Hooks.** Anyone may add to a hook. Its functions run as their package (decision 0121),
  in the chain of the event. Only the hook's owner and the owner's code may run it, so a
  package cannot fake another's event.
- **Services.** Any package may provide one. A guarded provider's answer is data: checked
  against the service's type and bounded in size before the core uses it.
- **Settings.** R44 of the API spec stands: only the owner's value, and the package's own
  code, set a package's setting.

## 3. One manifest

### 3.1 The data

One schema for every kind of package, read before any of its code runs:

| Field | Meaning |
|---|---|
| `name`, `version`, `summary` | as today |
| `api` | the edom API version it needs (§8.3) |
| `runtime` | `rust`, `control`, `elisp`, `(racket LANG)`, `(program ARGV ...)`, `(wasm FILE)`; built: `(program FILE ARG ...)` in `edom-package.sexp` (decision 0193), the others said by the file's kind |
| `depends` | packages with a lowest version, and a source for Lisp ones |
| `prefixes` | name prefixes beyond its own name (§2.2) |
| `powers` | what it asks for (below) |
| `settings` | its settings, with types and defaults |
| `exports` | the commands, modes, keymaps and hooks it defines, and what loads it: Emacs's autoloads |
| `enabled-by-default` | as today |

Powers are the grant kinds of SEC-0170 and SEC-0172, written by the author:
`(process "git" #:args ("status" ...))`, `(file "~/notes" read)` or `write`,
`(net "api.example.com")`, `(page "example.com")`, `(command "NAME")`,
`(function "NAME")`, `(advise "NAME")`, and the kinds that ask each time: `processes`,
`network`, `files`. A native package's `hosts` and `paths` become powers and are
enforced, which ends the Rust manifest's unenforced fields (API spec R41). A program a
`Program` setting names stays the owner's to name (decision 0101).

### 3.2 In each language

Rust:

```rust
Manifest::new("magit", "0.3", "A porcelain for git")
    .depends(&["vc"])
    .power(Power::process("git"))
    .power(Power::file("~/.gitconfig", Access::Read))
    .settings(vec![SettingSpec::new("diff-refine-hunk", SettingKind::Bool, "#f", "...")])
```

Control Lisp, its `define-package` read as text before load (as `#:depends` is now):

```racket
(define-package latex
  #:version "1.0"
  #:description "LaTeX as AUCTeX builds it"
  #:powers ((process "latexmk") (process "tectonic"))
  #:exports (#:commands (TeX-command-master TeX-next-error) #:modes (latex-mode)))
```

Elisp: package.el's headers, plus one header of edom's that Emacs ignores:

```elisp
;; Version: 0.12
;; Package-Requires: ((emacs "27.1") (inheritenv "0.1") (seq "2.24"))
;; Edom-Powers: ((process "direnv") (file "~/.config/direnv" read))
```

`;;;###autoload` cookies are scanned as text and give its `exports`, so an Elisp package
loads lazily with no `#:commands`. Most published Elisp packages will never carry
`Edom-Powers:`. For them, the powers come from the recipe that names the package
(`package-recipes`, decision 0104, gains `#:powers`), or from the owner's `use-package`
(below). elisp-lite's analysis of what the code calls (`make-process`, `url-retrieve`)
is shown in the trust question as a hint; it grants nothing.

### 3.3 use-package

- The trust question lists the powers the manifest asks for; the owner's yes grants them.
- `#:grants` in `use-package` becomes a narrowing: what is granted is the manifest's
  powers less what `#:grants` leaves out. A `#:grants` naming a power the manifest does
  not ask for is refused, saying so.
- For a package with no powers in its manifest (an Elisp package without the header and
  without a recipe that says), `#:grants` is the list of powers, and the question says
  "declared by you".
- Lisp authors stop writing "put this in `#:grants`" in their READMEs.

## 4. Elisp reaching the core

Every Elisp object that has a core counterpart is the core's object, with an Elisp
handle. Nothing is kept twice.

| Elisp | Core object | How | C-22 round |
|---|---|---|---|
| `define-minor-mode`, `define-derived-mode`, `define-globalized-minor-mode` | the core's modes (protocol `define-mode`, `define-derived-mode`) | `lib/modes.el` registers them; the mode's variable is the core's buffer-local setting | 3 |
| keymaps bound to a symbol (`foo-mode-map`), `use-local-map`, `minor-mode-map-alist`, `set-transient-map` | the core's keymaps, by symbol (0136) | `define-key` and `keymap-set` on such a map send `bind-key`; an unnamed keymap stays data until it is installed | 3 |
| hook variables | registry hooks | `add-hook` on a core or package hook subscribes; a `defvar` named `-hook` or `-functions` in a package defines a hook export; `run-hooks` of its own hook runs the registry hook, so other languages hear it | 3 (the bridge is added to round 3; it is not in C-22's list today) |
| `defface` | the face registry (protocol 18) | `defface` sends `define-face` | 3 |
| `defcustom` | a core setting (built) | | done |
| buffer-local variables | core buffer-local settings where they are settings; else Elisp values in the buffer's Lisp mirror | `setq-local`, `defvar-local`, `make-local-variable` | 2 |
| `process-environment`, `exec-path` (buffer-local) | the buffer's project environment at the process choke point, pushed data | `setq-local` sends it; the core reads it when it starts a process for the buffer | 4 |
| text properties in edom buffers | core text properties (`set-prop` ops) | | 2 |
| overlays | core ranges (0139) | `make-overlay`, `overlay-put`, `delete-overlay` | 2 |
| markers | core ranges | | 2 |
| `before-change-functions`, `after-change-functions` on typing | the core's after-change event | | 2 |
| `completing-read` with metadata, `annotation-function` | the minibuffer and the `annotate` service (async) | | 4 |
| windows (`selected-window`, `window-buffer`, `window-start`, `window-end`) | the core's windows | queries | 4 |
| `make-process`, `call-process`, timers, `url-retrieve` | the catalogue's operations | | 4 |
| `defun` | registry functions | after a load the runtime sends the names and arities it defined, one batch | 3 |
| `nadvice` | registry advice | `advice-add` on a name another package owns goes to the registry | 5 |

Rounds 2 to 4 of C-22 are what real packages need; round 5 (EIEIO, `cl-generic`,
transient, magit-section) is for magit. Round 5's "revised package rules for advice and
methods across packages" are §2.5 and §2.6.

## 5. Runtimes

| Runtime | Where it runs | What it may call | Confined by |
|---|---|---|---|
| **Rust, in-process** | edom's process, on the editor's thread; its jobs on threads of their own | all of `Ed`, `sync` and `async` | build-time rules and the capability facades; not at run time |
| **Racket: the owner's runtime** | a child process | the catalogue over the protocol, all registry calls | nothing: it runs his init files and the libraries he approved (SEC-0169) |
| **Racket: sandboxes** | one shared sandbox for packages with no powers; one per package with powers (SEC-0170) | the same, held to the package's principal and chain | Seatbelt, the in-process guard, one principal per connection |
| **elisp-lite** | inside a Racket runtime: the owner's for approved libraries, else a sandbox | the same, through the generated Elisp primitives | as its runtime |
| **other languages** | a child process the manifest's `runtime` names, started like the sandbox (`sandbox-exec`, `--socket-fd`) | the catalogue over the protocol; `api-info` returns the catalogue as data, as Neovim's `nvim_get_api_info` does, so a client library can be generated | Seatbelt and one principal per connection; never as the owner |
| **Wasm** (last) | in edom's process (wasmi), off the editor's thread except for `sync` cells within fuel | the WIT world generated from the catalogue | Wasm itself, and fuel as the budget |

**Rust packages.** The review found them unconfined, and in-process native code cannot
be confined. The design accepts that and narrows it:

- Only crates the owner builds into his edom are native packages (§8). There is no
  dynamic loading. Third-party compiled code is Wasm.
- The capability facades (API R49, R50) stay. Every manifest power is enforced at its
  choke point (§3.1). A well-behaved package is held to its manifest; a hostile one is
  not, and the docs say so.
- A native package is `Principal::Package(NAME)` in `decide`, with its manifest's powers as
  grants made by the build. So a guarded package that calls a native package's export is
  held to the chain like any other (§2.6), and `Principal::Core` means edom by itself and
  nothing else.

**Other languages.** The protocol is already language-neutral. A runtime in Guile, Chez,
Python or a compiled binary writes the same frames. The framing stays s-expressions; a
JSON framing is added only if a real package needs it.

**Wasm.** It comes last. It is the only way to confine third-party compiled code, and the
only non-Rust home that can answer `sync` cells. Adding wasmi is the owner's call
(decision 0039's measurements).

## 6. Shared machinery in the API

These are the thinning audit's P1 items. Each is a catalogue operation (so Lisp and Elisp
get it too) with an Emacs name where Emacs has one, and a Rust shape. Briefly:

| # | What | Rust | Lisp / Emacs |
|---|---|---|---|
| S1 | background job | `ed.spawn_job(name, work, then)`: `work: FnOnce(&JobCtx) -> T + Send`, with progress and a cancel token; `then: FnOnce(&mut Ed, T)` on the editor's thread | not needed (runtimes have threads); jobs show as progress reporters |
| S2 | bounded process run | `process::run_bounded(Run { program, args, dir, env, stdin, limit, deadline, token }) -> Output { status, stdout, stderr, truncated, timed_out }`, on a job | `call-process` with `#:limit` and `#:timeout`, `async` |
| S3 | process-output buffer | `ed.compilation_start(Compile { name, run, mode, cap, on_exit }) -> BufferId`, the last run only, capped | `compilation-start`, `async-shell-command` |
| S4 | next-error | `ed.set_locations(owner, buffer, Vec<Location { place, range, message, severity }>)`; the core's `next-error`, `previous-error`, `first-error` (`M-g n`) | `next-error-function` as pushed data: `(next-error-set-locations ...)` |
| S5 | diagnostics of an owner | `ed.replace_ranges_of(buffer, owner, ranges)`; `ed.set_diagnostics(buffer, owner, Vec<Diagnostic>)` gives counts, the segment, next and list | flymake's names: `flymake-make-diagnostic`, a report function |
| S6 | display-buffer | `ed.display_buffer(buffer, Action { side, size, reuse, fit, workspace, select })` | `display-buffer` with an action alist; `display-buffer-alist` as a setting |
| S7 | tabulated list | `TabulatedList { columns: Vec<Column { name, width, sort }>, rows: Vec<Row { id, cells }> }`, `ed.tabulated_list(buffer, list)`, the id and cell at point, marks | `tabulated-list-mode`, `tabulated-list-format`, `tabulated-list-entries`, `tabulated-list-print`, `tabulated-list-get-id` |
| S8 | section buffer | `section::SectionBuffer<T>` generic over its thing: render with an anchor, section at point, move, fold, cycle | magit-section's names, sections as data |
| S9 | edit-as-text | `ed.edit_as_text(buffer, EditSession { finish, abort })`: read-only off, keys swapped, `C-c C-c` and `C-c C-k`, undo forgotten at the end | wdired's shape: `(edit-as-text BUFFER #:finish F #:abort G)` |
| S10 | multi-buffer edit with rollback | `ed.edit_group(|g| ...)`: edits in several buffers as one undo step (invariant 3), all or none; `restore_text(buffer, snapshot)` | `atomic-change-group` across buffers: `(with-edit-group ...)` |
| S11 | JSON-RPC client | `ed.rpc_connect(Endpoint, Framing::{ContentLength, Newline}) -> Rpc`; `request(method, params, then)`, `notify`, a handler for the server's requests, a bounded inbox, cancellation | jsonrpc.el's names: `jsonrpc-request`, `jsonrpc-async-request`, `jsonrpc-notify` |
| S12 | completion popup | the core's front end, shared with the input method; packages give backends | `completion-at-point-functions`: a capf returns `(START END COLLECTION . PROPS)`, its collection `async` |

Also from the audit: `package_state_or_default` (S13); the small helpers (S14: one
civil date, `one_line`, XML escape, unique names, `mode_string`, `locate_dominating_file`)
in `edom_api::{text,time,fs,unicode}`; file-local variables as `hack-local-variables`
(latex now, elisp-lite later); an HTML-to-faced-text renderer as `shr` (helia now,
elisp-lite later). Each lands with its users moved onto it in the same change.

## 7. Migration

Each step lands on its own and is tested on its own. Breaking is fine before publishing
(publication-prep decisions, 2026-11-20). Package work after step 4 happens in each
package's repository.

1. **Mechanical thinning** (the audit's P0). Small helpers into `edom_api`; bookmark's
   readers onto `read_forms` and `Sexp` (with `;` comments); test helpers into
   `tests/support`; porcelain tests out of vc; the shared diff plumbing into vc; dead code
   out; the agda and majutsu bugs fixed. *Breaks:* nothing visible but marginalia's dates
   (now local, a fix) and one string escaping.
2. **Shared machinery** (P1, §6), in this order: S1 and S2 first, since the rest use them;
   then S13, S6, S5, S4, S3, S10, S9, S7 with S8, S11, S12, `hack-local-variables`, `shr`.
   Each is its own change, with every package that copied it moved onto it at once.
   *Breaks:* `PACKAGE_API_VERSION` at each step; vc R31 and R32's deadline wording under
   S2; agda's window tests under S6; lsp's and wgrep's save behaviour is settled under S10.
3. **Boundaries the split needs.** vc stops knowing the porcelains (`mode`, `slot`,
   `Info`, `MessageAction` and the porcelains' modes supplied by each porcelain;
   VC-0013 revised); `section.rs` loses vc's `Thing` and `Area` (S8 made it generic); jinx's
   face and owner leave the core and engine (a wavy-underline face attribute); a
   `ProjectEnvChanged` event so envrc no longer depends on lsp; the remote-control
   methods scoped off the general `Ed`. *Breaks:* `edom_vc`'s porcelain interface; the
   engine's special case for `SPELL_FACE`.
4. **The split** (§8). The distribution crate and `edom-dist`; the fixture package; the
   facade checks as a library in `edom-test-support`; each package to
   `~/edom-packages/edom-NAME` with its history (`git subtree split -P packages/NAME`), renamed `edom-NAME` (§8.7), its
   tests, its spec file and its private decisions from now on; features declared and upstream names mapped (§8.7), edom-vc's `vc-` names renamed; integration tests that
   need real packages move to the package they test, or onto the fixture. *Breaks:* every
   native package's name and setting prefix (`magit` becomes `edom-magit`); the
   edom repository's own binary has no packages but remote-control; the owner's app is
   built from his distribution.
5. **The catalogue** (§1). The generator, then today's queries and ops written in it with
   no change of behaviour; then the protocol's enums and the Racket encoders generated;
   then the forwarding `Ed` methods generated, keeping their current Rust names. Renames
   to Emacs names come after, one API version at a time, each with the old name kept for
   one version so the package repositories move at their own pace. *Breaks:* protocol.md's
   message list becomes generated; the facade test's operation half is replaced.
6. **Functions and return values** (§2.1 to §2.4, §2.6's calls). Function cells,
   `Ed::define_function`, `Ed::call`, `Ed::call_sync`, the request `call` (protocol 26),
   `run-command` returning the value, control's `#%top` and elisp-lite's `symbol-function`
   falling back to the registry, `CallFunction` in `decide`, the `function` grant.
   *Breaks:* `run-command`'s reply; a native command handler's return type; the protocol
   version.
7. **Advice at the registry** (§2.5, §2.6's advice). *Breaks:* `advise_command` becomes
   `advise`; advice kept by the runtimes moves to the core; describe-function's text.
8. **Hooks and services in every language** (§2.4). Package hooks with value arguments,
   heard by `add-hook` from Lisp and Elisp; `define-hook` and `run-hooks` in the control
   Lisp; services answered from Lisp as async or pushed; `annotate` async with a cache.
   *Breaks:* the `Hook` trait (its arguments must convert to values); the affected
   services' signatures.
9. **One manifest** (§3). Powers in `define-package`, `Edom-Powers:`, recipes with
   powers, autoload cookies scanned, `#:grants` as a narrowing, a native manifest's hosts
   and paths enforced, native packages as `Principal::Package`. *Breaks:* `#:grants`'s
   meaning; `Manifest`'s fields; API spec R41 is withdrawn.
10. **The Lisp host through the generated layer.** `lisp-host` serves requests through
    `edom_api::gen::dispatch` instead of calling `Editor` directly, so there is one binding
    onto the core. Built by decision 0189 as `edom_api::host::dispatch` over the request
    types of `edom_api::dispatch::request`. *Breaks:* nothing outside the host.
11. **Audits per package**, in each package's repository: its settings and hooks against
    its Emacs namesake's `defcustom`s and hooks, each marked provided, hard-coded on
    purpose, or out, as a table in its spec; the functions its namesake's users call
    exported (`magit-get-current-branch`, `dired-get-marked-files`,
    `bookmark-get-filename`, `eglot-current-server`). One package per change. *Breaks:*
    nothing.
12. **latex to the control Lisp**, the first port, in edom-latex's repository: about 400
    lines of `#lang control` over S2, S3, S4, `hack-local-variables` and the `process`
    powers of its manifest, still named `edom-latex` and providing `tex` and `latex`
    (§8.7); the Rust crate is retired; the owner's init declares it with `use-package`. Acceptance: latex's spec rules, carried over, pass against the Lisp
    package. *Breaks:* latex's setting names follow AUCTeX's where they differ. Built by
    decision 0191: the control Lisp's library gained the shared machinery (`compilation-start`,
    the location lists, `compilation-mode`, `file-local-variables-alist`, ...), the core
    `after-load-functions`, and `define-package` `#:provides`.
13. **Real Elisp packages**, as the C-22 rounds land, each replacing its native package
    when the upstream package's own tests and edom's spec rules for it pass:
    marginalia.el (rounds 3 and 4, `annotate` async); wgrep (round 2, with round 4's file
    writes); envrc.el (round 4, the environment as pushed data). The native repository is
    retired. Then dired, bookmark and magit are decided by measurement. *Breaks:* each
    package's settings become its upstream names. Measured by decision 0192 with only round
    1 built: wgrep 3.0.0 and envrc 0.16 do not load (0 of 6 and 0 of 17 of their tests),
    marginalia 2.13 loads but has no suite and is never asked by the prompt; all three stay
    native until rounds 2 to 4 land. wgrep and envrc are fetched, pinned, as suites of
    `run-suite.rkt`.
14. **Other runtimes** (§5): the manifest's `runtime` field, `api-info`. Built by decision
    0193: a program package's manifest is `edom-package.sexp`, `#:runtime (program FILE ARG
    ...)`, FILE a file of the package (a script's `#!` naming its interpreter by an absolute
    path); the core runs a checked copy of it under `lisp-host/sandbox/program.sb` in a
    runtime of its own as `Principal::Package(NAME)`; `api-info` (protocol 29) answers the
    catalogue's wire operations as data. *Breaks:* nothing (protocol 29 accepts 3 to 28).
15. **Wasm** (§5), when the owner approves wasmi.

## 8. Packages outside the edom repository

### 8.1 What stays in the edom repository

The core crates (`core`, `engine`, `style`, `webview`, `terminal`, `syntax`, `protocol`,
`lisp-host`, `shell`), the Lisp (`lisp/`), `edom-api`, the catalogue and its generator,
`edom-dist` (what became of `packages/builtin`), `edom-test-support`, and one package:
`remote-control`. It stays because it is the switch for edom-ctl's socket, a security
feature of the core, and the server it switches is the core's. It stays a package (not
code in the core) because it is off by default and enabled by name like any package, and
because it keeps the facade exercised by a real package in the core's own CI.

Every other package moves to its own repository, `~/edom-packages/edom-NAME` (local,
never pushed), and is named `edom-NAME` from then on (§8.7): edom-agda, edom-bookmark,
edom-dired, edom-envrc, edom-helia, edom-jinx, edom-latex, edom-lsp, edom-magit,
edom-majutsu, edom-marginalia, edom-vc, edom-wgrep.

### 8.2 How an app is assembled

Rust packages are compiled in, so an app is a Cargo build. The design uses Cargo itself as
the distribution manifest, with no second format:

- `shell` becomes a library with a small binary. `edom_shell::run(packages)` takes the
  list of native packages to register. edom's own binary passes only `remote-control`.
- A **distribution** is a crate of its own: the owner's is `~/edom-packages/dist`. Its
  `Cargo.toml` names `edom-shell` and the package crates, each by git URL and revision or
  by local path; its `Cargo.lock` pins every commit, as `packages.lock` pins Lisp
  packages. Its `main.rs` is one line:

  ```rust
  edom_dist::main!(edom_vc, edom_magit, edom_majutsu, edom_lsp, edom_envrc, edom_dired,
                   edom_jinx, edom_bookmark, edom_helia, edom_agda, edom_marginalia,
                   edom_wgrep);
  ```

  The macro calls each crate's `package()` and hands the list to `run`.
- The core registers the list in dependency order from the manifests' `depends`, so the
  order of the list does not matter (it matters today). A package whose dependency is not
  in the build is listed with the error "NAME needs DEP, which is not in this build" and
  is not enabled.
- **Local development:** `[patch."URL"] edom-magit = { path = "../edom-magit" }` in the
  distribution, or path dependencies outright. Working on edom and a package together is
  the same patch pointing `edom-api` at the edom checkout.
- The macOS bundle is built from a distribution: `just bundle DIST=~/edom-packages/dist`.
  The owner's nix configuration builds the distribution; that file is his.
- Lisp and Elisp packages are not in the distribution. They come from their repositories
  through `use-package` in the init files, fetched, locked, trusted and loaded as built
  now (decisions 0065, 0080 to 0084, 0104). A package with Rust and Lisp parts is two
  packages: the Rust one in the distribution, the Lisp one depending on it by name.

### 8.3 Versions

- `edom-api` has a crate version. While it is `0.x`, `x` is `PACKAGE_API_VERSION`, so a
  breaking change is a new minor, which Cargo treats as incompatible. A package declares
  `edom-api = "0.33"` (by git revision until anything is published).
- `edom-api`'s `Cargo.toml` sets `links = "edom-api"`, so one build cannot hold two
  versions of it: Cargo refuses the build. The run-time check of `manifest.api` stays for
  the runtimes Cargo does not build (Lisp, other languages, Wasm).
- A Lisp package says the API it needs with `#:api N` in `define-package`; the protocol
  version covers the wire; each catalogue operation's `since` says when it came, so the
  loader can name a missing operation rather than fail at its first call.

### 8.4 Testing

- **The core's CI tests the API without the packages.** The fixture package is the guide's
  `tally` (`packages/api/tests/guide/`), grown to use every group of `Ed` and every kind of
  registry cell. The integration tests that used real packages for core behaviour (trust,
  principals, sessions) use the fixture or a package defined in the test.
- **`edom-test-support`** (today's `tests/support`, plus what packages copied: `keys`,
  `type_str`, `wait_until`, a fake HTTP server, a fake LSP server) is a crate of the edom
  repository. A package repository takes `edom-api`, `edom-test-support` and (for tests
  only) `edom-core` at one pinned revision.
- **The facade rules travel as a library.** `edom_test_support::facade::check_crate(dir)`
  holds a package crate to API R6 to R9, R34 and R50; each package repository calls it from
  a one-line test.
- **The spec travels too.** Each package's spec file moves with it; `check-spec.py` takes a
  root and runs in any repository; the spec index links to each package's file.
- **Against edom's head:** `scripts/test-packages.sh` in the edom repository runs every
  `~/edom-packages/*` test suite with `edom-api` patched to the working checkout, so an API
  change is seen breaking its users before it lands.
- **In CI** (decision 0201): each package repository and the distribution run edom's
  reusable workflow (`.github/workflows/package.yml`) against edom's main, with edom's
  crates patched to that checkout; edom's `packages` workflow runs it over all of them after
  `ci` passes on main.

### 8.5 vc, and dependencies between package repositories

vc becomes a library package in its own repository, `edom-vc`: the diff model, jobs,
message buffers, the branch segment, the section view over S8. magit and majutsu depend on
it twice: as a crate in `Cargo.toml` (git URL and revision) and by name in `depends`. The
distribution lists vc too. Cargo resolves one `edom-vc` for the build, so the porcelains
must agree on its version, which Cargo checks. vc's events and services (`VcBufferService`,
0148) stay Rust-to-Rust between the crates; vc's functions and hooks are also registry
exports from step 6 on, which is the "vc Lisp surface" the audit asks for before the
porcelains' command layers can move to Lisp.

vc's own names change. Emacs's `vc.el` is `vc`, and its `vc-` names are that package's, so
edom-vc's cells become `edom-vc-...` (its faces, its hooks, its services' names).

A Lisp package depends on a native one by name only (`#:depends (edom-vc)`), and is refused
at load when the build lacks it. A native package cannot depend on a Lisp one (decision
0050).

### 8.6 When the split happens

The first proposal was to split right after the mechanical thinning, before the
catalogue. This design moves it two steps later: after the shared machinery (step 2) and
the boundary fixes (step 3), still before the catalogue.

- The shared machinery takes code out of nine packages into `edom_api` and the core. In
  one workspace each item is one change, tested against all its users at once. After the
  split each item is an API release plus nine coordinated changes in nine repositories.
- The boundary fixes are prerequisites, not options: the core names vc's `Thing` and
  `Area`, the engine names jinx's face, vc's tests depend on magit and majutsu, and envrc
  depends on lsp. A package cannot leave while the core names its vocabulary, and vc
  cannot leave while its tests need its dependents.
- The catalogue and the registry, by contrast, are mostly additive for packages. Step 5
  keeps the Rust names and step 6 adds methods. They can run while the packages are in
  their own repositories.

### 8.7 Names: a native package is `edom-NAME`; a feature has one provider

A native package that re-implements an Emacs package must not take that package's name.
The real package can run under elisp-lite, and the two would collide; the name also
belongs to its project.

- **The package's name.** Every native package outside the core is `edom-NAME`
  everywhere: its registry name, its principal, its repository
  (`~/edom-packages/edom-NAME`), its crate (already `edom-NAME`), what `use-package`,
  `package-enable` and `list-packages` call it, and its settings' prefix
  (`edom-magit-diff-refine-hunk`). This holds for packages that re-implement nothing as
  well (edom-vc, edom-helia, edom-bookmark), so there is one rule. remote-control is part of
  the core (§8.1) and keeps its name and its `remote-control-` settings.
- **Features.** A re-implementation declares in its manifest the feature it stands in for
  (Emacs's `provide` name) and the names of that feature it defines:

  ```rust
  Manifest::new("edom-magit", "0.3", "A porcelain for git")
      .provides(Feature::new("magit")
          .commands(&["magit-status", "magit-dispatch", "magit-log", ..])
          .keymaps(&["magit-status-mode-map", ..])
          .settings(&[("magit-diff-refine-hunk", "edom-magit-diff-refine-hunk")])
          .hooks(&[("magit-post-refresh-hook", "edom-magit-post-refresh-hook")]))
  ```

  | Native package | Feature |
  |---|---|
  | edom-agda | `agda2-mode` |
  | edom-bookmark | `bookmark` |
  | edom-dired | `dired` |
  | edom-envrc | `envrc` |
  | edom-helia | `helia` |
  | edom-jinx | `jinx` |
  | edom-latex | `tex`, `latex` (AUCTeX) |
  | edom-lsp | `lsp-mode` |
  | edom-magit | `magit` |
  | edom-majutsu | `majutsu` |
  | edom-marginalia | `marginalia` |
  | edom-wgrep | `wgrep` |
  | edom-vc | none |

- **One provider at a time.** A feature has at most one provider in a session: the native
  package, or the real package under elisp-lite. The one enabled first holds it. Native
  packages are enabled when the session starts, before the init files' `use-package`
  forms load anything, so a native package enabled by default holds its feature unless
  the init disables it. Loading the second provider is refused, and nothing of it is
  loaded: "magit is provided by edom-magit. To use magit.el instead, add
  (use-package edom-magit #:disabled #t) to your init." Disabling the holder frees the
  feature at once, and `reload-init` or the next start loads the other.
- **Command names.** A re-implementation's commands keep the upstream names where they do
  what upstream's do (`magit-status`, `wgrep-change-to-wgrep-mode`), for muscle memory and
  for the upstream manual. They are feature names, which exist only while their package
  holds the feature. When both providers are installed, only the holder's commands, keymaps
  and keys exist; the other's are not registered at all, so `describe-key` and `M-x` never
  see two of anything. Commands with no upstream counterpart are `edom-NAME-...` and exist
  while the package is enabled.
- **Settings and hooks named after upstream.** The package's own cells are
  `edom-NAME-...`. Where one means what an upstream option or hook means, the manifest maps
  the upstream name onto it, and while the package holds the feature the upstream name is
  an alias of it: `(setopt magit-diff-refine-hunk t)` and
  `(add-hook 'magit-post-refresh-hook f)` work with either provider. A value set for an
  upstream name before either provider loads is kept by name, as the API spec's R25 keeps
  settings, and the holder takes it. If the value does not fit the holder's type, it is
  refused at that point, with a message naming both packages. An upstream name the native
  package does not map is unbound while it holds the feature, and setting it says so
  ("magit-section-visibility-indicator is magit.el's; edom-magit has no such option").
- **Elisp that requires the feature.** `(require 'magit)` from Elisp while edom-magit holds
  `magit` signals an error naming the reason: Elisp extensions of magit (magit-todos, forge)
  need magit.el's code, which a native package does not have. Lisp packages that want the
  native one depend on `edom-magit` by name.
- **Docstrings and text.** Commands that keep upstream names get docstrings written for
  edom, not copied from the upstream source. A licence audit is running at the same time,
  and its findings may add constraints on reusing upstream names, docstrings or manuals.

## 9. Open questions for the owner

1. **wasmi** (step 15): a new dependency, 16 crates and 2.35 MB (decision 0039). Without
   it, third-party compiled code cannot be confined, and `sync` cells can only be
   implemented in Rust.
2. **Where the distribution lives.** The proposal is `~/edom-packages/dist`, built by your
   nix configuration. The alternative is a directory inside your nix configuration itself.
   Either way, your app is "edom plus this list", and a package you remove from the list is
   gone from the app.
3. **latex as a Lisp package** (step 12) runs `latexmk`, so it holds a power. Fetched and
   trusted, it runs in a sandboxed runtime of its own, about 136 MiB more memory. If you
   approve its content with `approve-library`, it runs in your own runtime with your
   rights and costs nothing extra. Which do you want for your own packages by default?
4. **The packages' private extension traits** (the audit's item 28: 63 traits, about 900
   lines declared twice) become free functions. This changes a convention of BM-0001 and
   0039. After the split, each package repository would follow whichever rule you choose.
