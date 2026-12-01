# Decisions: elisp-lite (C)

Same format as `../decisions.md`.

## C-01 Elisp compiles to Racket closures

- **Date:** 2026-11-14
- **Context:** The design goal is one core IR shared with the control Lisp. Elisp macros are
  defined and used form by form (and by libraries loaded at run time), so a file cannot be
  expanded ahead of time into one Racket module.
- **Decision:** Each top-level form is read, macro-expanded and compiled to a tree of Racket
  closures (`compile.rkt`), then run. Lexical variables are resolved at compile time to a slot in
  a chain of frame vectors; one frame per `let` or call, so closures capture fresh bindings.
  Function calls read the symbol's function cell at call time. A `#lang elisp-lite` module keeps
  its body as text and evaluates it at instantiation.
- **Alternatives:** Generating Racket syntax and calling `eval` per form (native code, but the
  expander and compiler cost milliseconds per form, which is too slow for thousands of test
  forms); an AST-walking interpreter (simpler, several times slower). Compiling hot functions to
  Racket syntax later is compatible with this design, because values and cells would not change.
- **Measured (M1 Pro, Racket 9.3 CS):** s.el loads in 7 ms, dash.el in 25 ms; `(fib 25)` takes
  about 20 ms; a 10^6-iteration `while` loop about 0.3 s.

## C-02 Elisp values are Racket values

- **Decision:** nil is `'()`; `t` is the symbol `t`; symbols are Racket symbols (keywords are
  symbols whose names start with a colon); integers and floats are Racket exact integers and
  flonums; characters are integers; strings are Racket strings; conses are Racket pairs; vectors
  and hash tables are Racket's mutable ones; functions are Racket procedures. Racket's `#f` is
  accepted as false by Elisp conditionals so Racket predicates can be used directly, but `nil`
  is always `'()`. The full table is in `lisp/elisp-lite/README.md`.
- **Why:** Front ends then interoperate with no marshalling: an Elisp list is a Racket list, an
  Elisp function can be called from Racket and the reverse.
- **Alternatives:** A distinct `nil` object and `mcons` cells (faithful mutation, but every list
  crossing the boundary would need converting, and `apply`, rest arguments and quoted data would
  all pay for it).

## C-03 `setcar`/`setcdr` mutate Racket pairs in place

- **Context:** Racket pairs are immutable; Elisp conses are not, and real libraries use `setcar`,
  `setcdr`, `nreverse`, `nconc` and destructive `sort`.
- **Decision:** Use `unsafe-set-immutable-car!` and `unsafe-set-immutable-cdr!`. Racket CS caches
  the result of `list?` on pairs, so a pair that Racket code has asked `list?` about must not
  later become improper or circular. The data primitives are written to avoid this: they walk
  pairs directly and copy a list before handing it to `apply` or to a Racket list function. The
  macro expanders written in Racket do splice code forms with quasiquote, which checks `list?`,
  so the guarantee does not cover program text that is later mutated as data.
- **Risk:** Racket code (outside elisp-lite, or a macro expander here) calls `list?`, a
  list-checking contract or `map` on an Elisp list, and Elisp code then makes that same list
  improper or circular. Growing a list with `nconc` or shortening it with `(setcdr x nil)` is
  safe (it stays a proper list). This has not been audited exhaustively or stress-tested.
- **Alternatives:** `mcons` (see C-02).

## C-04 Strings are Racket strings; text properties live in a side table

- **Decision:** An Elisp string is a Racket string. The reader and string functions produce
  mutable strings, so `aset` works. Text properties are stored in a weak `eq`-keyed table from
  the string object to a list of runs; `propertize`, `concat`, `substring`, `copy-sequence`,
  `split-string`, `string-trim` and temp-buffer insertion and extraction preserve them.
- **Alternatives:** A string struct holding text and properties (every Racket API taking a string,
  including `api.rkt`, would need unwrapping).
- **Limits:** No unibyte/multibyte distinction. A character that is not a Unicode scalar value
  cannot be stored in a string.

## C-05 Dynamic binding is shallow binding on symbol cells

- **Context:** The project brief suggests Racket parameters for `defvar` variables.
- **Decision:** Each symbol has one cell. `let` on a special variable saves the cell's value,
  assigns the new one and restores the old one in a `dynamic-wind` post thunk, so it is undone on
  normal exit, `throw`, errors and breaks. Reads are a field access.
- **Alternatives:** Racket parameters (correct across Racket threads, but every read costs a
  parameter lookup and `setq` needs care; Elisp has one thread of control per command, so
  per-thread bindings buy nothing yet). Revisit if commands ever run concurrently.
- **Revised by** C-24: specified for guarded packages' threads (one thread of control at a
  time; bindings seen across, undone on every unwinding exit).

## C-06 All code is lexically bound

- **Decision:** Every file is evaluated as if it had `lexical-binding: t`. s.el 1.13.0 has no
  cookie and still passes its suite this way.
- **Alternatives:** Honour the cookie and implement dynamic-by-default binding for files without
  it. Deferred until a target library needs it.

## C-07 Emacs regexps are translated to Racket regexps

- **Decision:** `regexp.rkt` rewrites Emacs syntax into `pregexp` syntax and caches the compiled
  result per pattern and case-fold flag. `^`, `$`, `` \` ``, `\<`, `\>`, `\b` are written as
  single-character lookarounds, and the matcher passes the character before the start offset as
  lookbehind context, so anchors behave correctly when matching starts in the middle of a string.
  Named classes map to Unicode properties (`[[:alpha:]]` is `\p{L}`, `\p{M}`, `\p{Nl}`), expanded
  into alternations because Racket does not allow `\p{..}` inside brackets.
- **Limits:** A fixed word-character definition instead of syntax tables; no `\c`, no `\=`;
  `\(?N:` groups are numbered in order.
- **Alternatives:** Writing a backtracking matcher for Emacs syntax (full fidelity, much more
  code, slower than Racket's matcher).
- **Revised by** C-19 and C-23 (syntax tables, per buffer) and C-24 (the core's translator
  speaks this dialect).

## C-08 Errors and `throw`

- **Decision:** `signal` raises an `el-signal` exception (a subtype of `exn:fail`) carrying the
  error symbol and data. `condition-case` is `with-handlers` over `exn:fail?`; exceptions raised
  by Racket primitives are mapped to conditions (`exn:fail:contract` to `wrong-type-argument`,
  arity errors to `wrong-number-of-arguments`, division by zero to `arith-error`). `throw` raises
  an `el-throw` value that only `catch` handles; a list of active catch tags lets `throw` signal
  `no-catch` when nothing will catch it. A call-depth counter turns runaway recursion into
  `excessive-lisp-nesting` (limit `max-lisp-eval-depth`, default 1600 nested calls).

## C-09 Commands, effect classes and keys

- **Decision:** `defun` with an `interactive` form calls `register-command!` when the `defun` is
  evaluated. The effect class defaults to `reversible`; `(declare (edom-effect CLASS))` overrides
  it. The source line comes from the reader's position table and the file from the file being
  loaded. The registered procedure calls the function through its symbol, so redefinition takes
  effect, and it accepts optional explicit arguments.
- **Keys:** `kbd` returns a vector of events (integers with Emacs modifier bits, symbols for
  function keys). `global-set-key`, `keymap-global-set` and `define-key` on `global-map` convert
  events to protocol section 10 syntax and call `bind-key!` on layer `"global"`. Other keymaps are
  data only. Hyper and Alt modifiers are rejected.

## C-10 Buffers

- **Decision:** Buffer primitives call only `lisp/runtime/api.rkt` and convert positions at that
  boundary. `save-excursion` keeps the saved point as an offset that elisp-lite's own insert and
  delete primitives adjust. `with-temp-buffer` uses an in-memory backend defined in `buffer.rkt`
  that also records text properties. Regexp searches read the whole buffer text per call.
- **Alternatives:** Mirroring the buffer text on the Lisp side (fast searches, but needs change
  notifications from the core).
- **2026-11-17:** single characters (what line and word motion walk) are read through a
  window of 4096 characters fetched with one query and dropped at elisp-lite's next edit of
  that buffer. It assumes, as the runtime does for point, that nothing else edits the buffer
  while a command runs. A tier 1 command went from 32 requests to 6 (`docs/design/measurements.md`).

## C-11 Pass rates and what counts as out of scope

- **Decision:** A test passes only when every example in its `defexamples` form passes. The pass
  rate is passes over all tests; out-of-scope tests stay in the denominator. `out-of-scope.rkt`
  lists tests excluded for GNU Emacs implementation quirks with a reason each. It is empty.
- **Revised by** C-24: it lists 29 tests; a summary's out-of-scope count also takes in
  `:expensive-test` skips.
- **Unicode approximations made to pass tests:** `ucs-normalize-combining-chars` (used by
  `s-reverse`) is the set of characters in general categories Mn and Me rather than the characters
  with a non-zero canonical combining class.

## C-12 GPL sources

- **Decision:** Nothing from s.el, dash.el, subr.el, cl-lib or other GNU Emacs Lisp sources is
  committed. `prelude.el` and the Racket macro files are written from the documented behaviour.

## C-13 Contract changes proposed to the lead (not made here)

`lisp/runtime/api.rkt` is fixed, so these are proposals only.

1. **Prefix argument.** The protocol's `invoke` carries `prefix-arg` and `args`, but a `command`
   procedure "takes no required arguments" and there is no way to read the prefix argument.
   Proposal: a `current-prefix-arg` parameter in `api.rkt` (or an invoke-context struct) that the
   runtime sets around each invoke. Until then elisp-lite reads its own Elisp variable
   `current-prefix-arg` (nil unless something sets it), and registered procedures accept optional
   explicit arguments.
   *Done in D-18:* `api.rkt` has `current-invoke-context`; a registered command binds
   `current-prefix-arg` from it and takes the invoke's `args` as its arguments.
2. **Reading buffer text for searches.** `re-search-forward`, `looking-at` and friends fetch the
   whole buffer with `buffer-substring` on every call, which is one query round trip per search
   and O(buffer) each time. Proposal: either a buffer revision number in `buffer-backend` so a
   front end can cache the text, or a `search` query in the protocol.
3. **Text properties in real buffers.** `buffer-backend` has no property operations although the
   protocol has `set-prop`. elisp-lite keeps properties only in its own temporary buffers.
4. **Keymap layers.** Only layer `"global"` is used. Mode keymaps built with `make-sparse-keymap`
   are plain data on the Lisp side. A way to create and activate layers would be needed for modes.
5. **Shared registry in tests.** `raco test lisp` runs every test module in one process, so
   `reset-registry!` in one module's tests clears registrations made when another module was
   instantiated. `#lang elisp-lite` modules export `elisp-lite-reload!` to re-register; tests that
   need a clean registry could instead parameterize it.

## C-14 Tier 1: unmodified, self-contained Elisp libraries

- **Date:** 2026-11-17
- **Context:** The owner asked whether a minimal Emacs kernel could run Elisp packages with
  no change. A general kernel is out (decision 0016; the C core of GNU Emacs, display and
  processes included, is most of Emacs). What is worth having is the part where packages
  are libraries: pure functions over data, and simple commands over the current buffer.
- **Decision:** Tier 1 is the set of Elisp libraries that run on elisp-lite unmodified,
  loaded as edom packages (C-15). Its interface is the Emacs Lisp Reference Manual's,
  reduced to:
  - **Language:** everything in the README's "What is supported", plus `define-inline`
    (a function whose `inline-quote` template is its body), `autoload` (a stub that loads
    the file on first call), `defcustom` (a user option, C-17), `provide`/`require`
    (searched in the package's own directory), `with-eval-after-load` (dropped).
  - **subr, subr-x, cl-lib, seq, pcase, gv, rx:** the subset the target libraries use;
    `setf` also through a function's compiler macro.
  - **Buffers:** the current buffer (edom's while a command runs), buffers made with
    `get-buffer-create`, `generate-new-buffer` or `with-temp-buffer` (in memory, not
    shown), `set-buffer`, `with-current-buffer`, `save-excursion`, `save-current-buffer`;
    markers (`make-marker`, `point-marker`, `copy-marker`, `set-marker`, insertion types;
    arithmetic takes markers); the mark and the region (`push-mark`, `set-mark`,
    `region-beginning`, `region-end`, `use-region-p`, `transient-mark-mode`); the kill
    ring (`kill-new`, `kill-region`, `kill-line`, `kill-whole-line`, `yank`,
    `current-kill`); columns with tabs (`current-column`, `move-to-column`);
    `transpose-lines`; buffer-local variables (`defvar-local`, `setq-local`,
    `make-local-variable`, `buffer-local-value`, `default-value`); syntax tables reduced
    to character classes (`make-syntax-table`, `modify-syntax-entry`,
    `with-syntax-table`), which regexps (`\w`, `\b`, `\<`) and word motion follow; text
    properties in elisp-lite's own buffers.
  - **Regexps:** the manual's syntax as in C-07.
  - **Files:** file names (`expand-file-name` with `default-directory` and `~`,
    `file-relative-name`, `file-truename`, `abbreviate-file-name`), attributes
    (`file-attributes` and its accessors, times as `current-time-list` asks),
    predicates, directories (`directory-files`, `directory-files-recursively`,
    `file-expand-wildcards`, `make-directory`, `delete-directory`), changing files
    (`copy-file`, `copy-directory`, `rename-file`, `delete-file`, `make-symbolic-link`,
    `set-file-times`, `set-file-modes`), `insert-file-contents(-literally)`,
    `write-region`; unibyte strings and the coding systems UTF-8, Latin-1 and binary
    (C-20). All of it is held by the package guard.
  - **Commands:** `interactive` with a list form or the codes `p`, `P`, `d`, `r`, `m`, `i`
    (and the `*`, `@`, `^` prefixes); arguments an invoke carries replace the form.
    `global-set-key`, `keymap-global-set` and `define-key` on `global-map`.
  - **Versions:** `version<`, `version<=`, `version=`, `version-to-list`; elisp-lite claims
    Emacs 30.1.
- **Out of tier 1:** display (faces, overlays, font-lock, fringes), windows and frames,
  the minibuffer and every `interactive` code that reads input (`s`, `n`, `b`, `f`, ...),
  processes and network (`call-process`, `start-process`, `url-retrieve`), timers and
  idle timers, byte-code and native compilation, `advice-add` on primitives, major modes
  and mode hooks as more than data, keymaps other than the global map, narrowing, the
  undo list as data (edom's undo is the core's), dynamic binding as a file's default
  (C-06), EIEIO and `cl-defstruct`. A library that calls these loads, but the commands
  that would reach them are refused (C-16).
- **Revised by** C-23 (`with-eval-after-load` and `eval-after-load` run, hooks and modes
  are more than data) and decision 0108 (records and `cl-defstruct`); EIEIO stays out
  (C-22's round 5).
- **How a library declares itself loadable:** it does not; it is checked. After it loads,
  every function its code names is looked up (C-16). One that does not exist, and is not
  tested with `fboundp` first, makes the commands that reach it unloadable, and the
  package's report and the echo area list them. Nothing fails later in the middle of a
  command for want of a function elisp-lite never had.
- **Alternatives:** A list of supported packages (does not scale, and says nothing about a
  new version); loading and letting calls fail (what the owner asked to avoid); a GNU
  Emacs subprocess for the rest (a runtime dependency on GNU Emacs, against the project brief).

## C-15 Elisp libraries load as guarded packages

- **Date:** 2026-11-17
- **Decision:** `elisp-package-load` (`lisp/elisp-lite/package.rkt`) loads a library file,
  or a directory holding `NAME.el` (or exactly one `.el` file), under the guard of
  `lisp/runtime/package.rkt` (SEC-0070): while it loads, and whenever its commands run,
  it may touch files only below its own directory and what the owner granted, no
  network, no programs. `require` of a feature not yet provided searches that directory
  alone, so dependencies are loaded first, each as a package of its own (dash and s
  before f). The package is named as source files are (`source-file-string` of the
  path), so `describe-key` gives the command's Elisp file and line and the package.
- **Two ways in:**
  1. **The host:** a `--package` path ending in `.el`, or a directory, is loaded by this
     loader (`load-package!` hands it over). The core then knows the package by name,
     asks the owner when the guard refuses (`access-refused`), and sends grants.
  2. **The owner's configuration:** `(elisp-package "lib.el" ...)` in `#lang control`,
     relative to the init file. The library is guarded the same way, but the core did not
     start it, so it records its commands' principal as `(unknown)` and does not ask about
     refusals. This is the way until the package manifest (below) passes Elisp packages
     to the host.
- **Registering with the package manifest** (the Rust package API, built in parallel): an
  Elisp package is a manifest entry whose source is a `.el` file or a directory; the host
  passes it with `--package`, so nothing changes in the protocol. Its **name** is the
  library's feature (`string-inflection`); its **commands** are what
  `elisp-package-commands` reports (name, effect class); its **settings** are its user
  options (C-17: symbol, `:type`, `:group`, docstring), set with
  `customize-set-variable` when `package-set` names an Elisp package; its **grants** are
  the guard's file and network grants (none by default). Dependencies are manifest
  entries too, ordered before their users. `package-disable` of an Elisp package unbinds
  its commands' keys; unloading definitions is not attempted (`unload-feature` is not in
  tier 1).
- **Alternatives:** Loading Elisp with the init file's rights (no isolation for
  third-party code); one guard for all Elisp packages (one library's grant would cover
  all).

## C-16 What a library lacks is found by reading it, after it loads

- **Date:** 2026-11-17
- **Decision:** `analyze.rkt` macro-expands every top-level form of the files the library
  loaded (after loading, so its own macros are defined) and records, per definition, the
  functions it names in call position, with `#'`, and as the quoted first argument of
  `funcall` and `apply`. A named function is missing when it has no definition, is not a
  macro or special form, is not tested with `fboundp` or `functionp` anywhere in the
  library, and was not allowed with `#:allow`. `interactive` codes that need a prompt
  count as missing too.
  - A **command** that can reach a missing function, through any function packages
    defined, is refused: not registered, its key bindings dropped, listed in the
    package's `refused` with what it lacks, and said in the echo area when the owner's
    configuration loaded it.
  - Missing functions only other code reaches are listed as warnings (`missing`), for
    example dash's font-lock and Info helpers, which its list functions never call.
  - `#:strict? #t` refuses the whole package when anything is missing and takes back its
    features and definitions.
- **Limits:** A call through a variable (`(funcall fn)`) is not seen and fails at run time
  with `void-function`; a call in a branch that never runs counts.
- **Alternatives:** Refusing the whole package for any gap (refuses dash.el for its
  font-lock mode); tracing calls at run time (finds the gap only when it is hit).

## C-17 `defcustom` is a setting

- **Date:** 2026-11-17
- **Decision:** `defcustom` defines the variable as `defvar` does and records it in
  `edom-custom-variables` with its file, `:type` and `:group`, and the symbol properties
  `standard-value`, `custom-type` and `variable-documentation`. A package's report lists
  the options its files defined. `customize-set-variable`, `setopt` and
  `custom-set-variables` set them (through the option's `custom-set` function when it has
  one); `(elisp-setopt 'option value)` does it from `#lang control`, with #t as t and #f
  as nil. There is no Customize interface; the manifest's settings (C-15) are where the
  owner will see them.

## C-18 A command's effect class is inferred from what it can reach

- **Date:** 2026-11-17
- **Context:** Protocol section 8 holds every batch to its command's class. Elisp has no
  such declaration, and a library cannot be edited to add one.
- **Decision:** For a command from an Elisp package, `#:effects` given at load wins, then a
  `(declare (edom-effect CLASS))` in the function; otherwise the class is inferred:
  `local` at least (any command may move point); `reversible` if it can reach a primitive
  that edits a buffer (`insert`, `delete-region`, `replace-match`, `kill-region`, `yank`,
  `transpose-lines`, ...); `external` if it can reach one that changes files or acts
  through the core (`write-region`, `delete-file`, `rename-file`, `edom-run-command`,
  ...). Reaching follows calls through every function an Elisp package defined. The
  package report keeps the primitive that decided. Outside packages (`#lang elisp-lite`,
  `lisp/init`) an undeclared command stays `reversible` (C-09).
- **Limits:** Edits to elisp-lite's own temporary buffers count as edits, so a command that
  only builds a string in a temporary buffer is `reversible`; `#:effects` lowers it.
- **Alternatives:** One class for every Elisp command (too weak to edit, or too strong for
  a motion command); asking the owner per command.

## C-19 Mark, region, kill ring, named buffers and buffer-locals are Lisp-side

- **Date:** 2026-11-17
- **Decision:** `runtime/api.rkt` has no selection, clipboard or buffer-local storage, so
  elisp-lite keeps them: one mark per buffer (a marker), `mark-active` buffer-local, a kill
  ring of its own, named in-memory buffers, and buffer-local values swapped into the
  symbol cells when elisp-lite switches buffers and when a command starts (a `let` of a
  buffer-local variable across a buffer switch is not supported). The region of a command
  run from a key is therefore the mark the Elisp code set, not evil's visual selection,
  and `yank` yanks what Elisp killed, not the system clipboard.
- **Proposal (not made here):** a `selection` query and kill-ring operations in the
  protocol, so that `r` and `yank` use edom's region and clipboard.
- **Syntax tables:** one current table for all buffers, entries as syntax classes only;
  regexps compile per table and are cached per the table's word characters.
- **Revised by** C-23: each buffer has its own current syntax table and local keymap.

## C-20 Unibyte strings are marked strings

- **Date:** 2026-11-17
- **Decision:** A unibyte string is a Racket string of characters below 256 recorded in a
  weak table (`unibyte-strings`, core.rkt). `unibyte-string`, `encode-coding-string`,
  `string-to-unibyte`, text from a buffer after `(set-buffer-multibyte nil)`, and
  `concat` and `substring` of unibyte strings make one. `multibyte-string-p` is true for
  an unmarked string with a non-ASCII character (Emacs makes ASCII literals unibyte).
  Coding systems are UTF-8 (with its `-unix`, `-dos`, `-mac`, `prefer-`, `undecided`
  names), Latin-1, ASCII and binary; others signal `coding-system-error`.
- **Alternatives:** Bytes for unibyte strings (every string primitive would need a second
  case).

## C-21 Tier 1 libraries and their suites

- **Date:** 2026-11-17
- **Decision:** Besides s.el and dash.el: f.el 0.21.0 (files), ht.el 2.3 (hash tables),
  string-inflection 1.0.16 and move-text 2.0.10 (commands), fetched at pinned tags,
  checked against `scripts/elisp.sha256` and never committed. Each one's own ERT suite
  runs with `tools/run-suite.rkt`; f.el's in a fresh temporary directory (its
  playground). A test whose `ert-deftest` fails to load counts as a failure. f.el's tests
  that need `call-process` (its helper runs `chmod`) or the third-party `ert-async` are
  counted as failures, not as out of scope: they test documented behaviour that tier 1
  leaves out, not an implementation quirk.

## C-22 Elisp aims to be a superset of Emacs's documented Elisp (revises 0016)

- **Date:** 2026-11-20
- **Context:** Decision 0016 gave up general Emacs compatibility: edom ports what its owner
  uses, and elisp-lite was for small pure libraries. Measuring it showed the language core
  is largely there (75% of a 574-test corpus); what keeps big packages out is the standard
  library the manual documents (the C primitives, `simple.el`, `window.el`,
  `minibuffer.el`, font-lock, syntax, EIEIO, `cl-generic`), and all of it can be written
  clean-room from the manual. The owner set a new direction.
- **Decision (owner):** edom's Elisp is a superset of the interface the Emacs Lisp
  Reference Manual documents, wherever that interface can be met on edom's model without
  breaking the five invariants (one tree, one keymap, one undo, one capability system,
  input never blocks). Big real packages are the measure. The control Lisp and native
  packages stay first-class: Elisp is one of edom's languages, not the one beneath the
  others. This revises 0016's compatibility clause; the rest of 0016 (build what the owner
  uses first) stands.
- **What stays out:** redisplay internals and pixel geometry (`posn-*`, pixel sizes,
  fringes, child frames, an arbitrary `mode-line-format`), the `x-` and `ns-` window-system
  functions, bytecode, `.elc` and native compilation, dumping, `buffer-undo-list` as data
  (undo is the core's one log), `recursive-edit`, the server, TRAMP, `url.el`, and
  `auth-source` until it can be granted. Anything left out is honest about it: an
  unsupported function is unbound, and its `void-function` message names the reason; an
  unsupported use of a supported function signals `edom-unsupported`, a child of `error`.
  Nothing pretends to work by doing nothing (C-23).
- **How it is measured:** gate suites (GNU Emacs 30.1's own tests for buffers, editing
  functions, text properties, markers, search, syntax, `fns`, `data`, keymaps, the
  minibuffer, case conversion, `subr`, `simple`, `minibuffer`, `files`, `thingatpt`,
  EIEIO and `cl-generic`; they test elisp-lite, nothing of Emacs's is loaded) and staged
  packages that are only loaded at first (A: markdown-mode, rainbow-delimiters, hl-todo,
  which-key, marginalia, consult, embark, cape; B: transient, magit-section, yasnippet,
  smartparens, avy, expand-region). All are fetched at pinned versions with SHA-256 sums and
  never committed (C-12). Numbers are in `docs/design/measurements.md`.
- **Rounds:** (1) honest and measured: the silent no-ops fixed or made unbound,
  `edom-unsupported`, the gate suites and staged packages, load and call costs profiled;
  (2) buffers are edom's: a shared Emacs library for both Lisps, core buffers with a
  Lisp-side mirror, search through the core, markers as ranges, narrowing, text
  properties, syntax tables; (3) modes, keymaps in Emacs's precedence, faces, font-lock;
  (4) minibuffer, windows, timers, processes and files through the protocol; (5) EIEIO,
  `cl-generic`, transient, magit-section, revised package rules for advice and methods
  across packages, an expansion cache; (6) magit, org-element, an evil facade.
- **Alternatives:** keep 0016 (big packages never run, and every port is written again);
  GNU Emacs as a guest process with mirrored buffers (two runtimes, two undo logs, and
  Emacs's Lisp on the input path); compatibility with GNU Emacs's implementation rather
  than its manual (ties edom to its internals, and its source is GPL).

## C-23 Nothing pretends: unsupported is unbound, with a reason

- **Date:** 2026-11-20
- **Context:** Round 1 of C-22. Several functions and macros did nothing and returned
  nil where the manual describes an effect: `with-eval-after-load` dropped its body,
  `eval-after-load` was a no-op, `add-hook` ignored LOCAL and numeric DEPTH,
  `define-derived-mode` ignored its parent, hook, keymap and tables, `derived-mode-p` was
  always nil, `define-minor-mode` ignored `:keymap`, `:global`, `:lighter` and the mode's
  hooks and toggled when called from Lisp with no argument, `font-lock-*`,
  `custom-add-option` and `custom-autoload` were aliases of a no-op,
  `buffer-modified-p` and `called-interactively-p` were always nil, `intern` ignored its
  obarray, `compiled-function-p` was true of every function, and `byte-compile` was defined twice (the prelude's
  no-op, then `lib/subr.el`'s, which won because it loads later). A package that calls
  one of these goes wrong silently, which is worse than failing.
- **Decision:** what the manual documents and elisp-lite has is implemented from the
  manual: hooks (`lib/hooks.el`: LOCAL with `t` for the global value, DEPTH from -100 to
  100, the `run-hook-with-args` family and `run-hook-wrapped`), `after-load-alist` run by
  `provide` and at the end of each `load` (then `after-load-functions`, and
  `load-history`), modes (`lib/modes.el`: `define-derived-mode` with CHILD-map,
  -syntax-table, -abbrev-table and -hook inheriting from the parent's, `:after-hook`,
  `delay-mode-hooks` and `run-mode-hooks`, `derived-mode-p`, `provided-mode-derived-p`,
  `derived-mode-all-parents`; `define-minor-mode` with its keywords, ARG as the manual
  gives it, MODE-hook, -on-hook and -off-hook, `minor-mode-alist`,
  `minor-mode-map-alist`; `define-globalized-minor-mode` with `:predicate`;
  `kill-all-local-variables`; `fundamental-mode`, `text-mode`, `prog-mode`,
  `special-mode`; abbrev tables as data), buffer modification (ticks, the modified flag,
  `before-change-functions`, `after-change-functions`, `first-change-hook`,
  `buffer-read-only`, `with-silent-modifications`), `defface` and `facep`, font-lock
  keywords as data. What it does not have is unbound, so `fboundp` is honest; a table
  (`lisp/elisp-lite/unsupported.rkt`, symbol to reason, plus prefixes such as `x-`, `ns-`
  and `tramp-`) is consulted when a `void-function` message is made, so the error is the
  documented `void-function` with data `(FUNCTION)`, and its message adds the reason:
  "Symbol's function definition is void: posn-at-point (edom: pixel geometry ...)". The
  reasons say whether a thing is out for good (C-22's list) or comes in a later round.
  A supported function used in a way elisp-lite does not support signals the new
  condition `edom-unsupported` (a child of `error`) with data `(FUNCTION REASON)`:
  `narrow-to-region`, `read` from a buffer stream, an interactive code that reads input,
  `transpose-lines` with 0, an unknown `cl-loop` `being` kind. `edom-unsupported-reason`
  gives the reason to Elisp. A test checks that nothing in the table is bound.
- **Kept, because they are right on edom's model:** `font-lock-flush` (no buffer is
  fontified, so nothing is stale), `widen` and `buffer-narrowed-p` (no buffer can be
  narrowed), `minibufferp` (no buffer is a minibuffer), `make-obsolete` (its effect is the
  byte compiler's warning).
- **Also changed:** Emacs always has a current buffer, so elisp-lite does: when nothing
  made one current (Elisp run outside a command), it is `*scratch*`, an in-memory buffer.
  Each buffer has its current syntax table and local keymap (revising C-19's one table for
  all). A variable made local when set counts as local in the buffer that set it.
- **Limits:** change hooks run for Elisp's edits, not for the core's (typing into an edom
  buffer); round 2 connects them. Modes, their keymaps and faces are Elisp-side data that
  the core does not see until round 3. `called-interactively-p` is true in the body of
  the command `call-interactively`, `funcall-interactively` or a key called (the first
  command entered), and in functions without an `interactive` form that body calls, where
  Emacs would say nil. Syntax tables still keep only each entry's class.
- **Revised by** C-24: `called-interactively-p` is nil in the functions the body calls, as
  in Emacs.
- **Alternatives:** an error from every stub (a package that checks `fboundp` first
  cannot tell); `edom-unsupported` instead of `void-function` for unbound functions (code
  written for Emacs handles `void-function`, and Emacs signals it).

## C-24 One regexp dialect; dynamic binding across guarded threads; `called-interactively-p` as Emacs's

- **Date:** 2026-11-21
- **Context:** The specification (`docs/spec/lisp/elisp-lite.md`, `control-library.md`)
  found two regexp translators that disagreed: elisp-lite's (`regexp.rkt`, used for strings
  and Lisp-side buffers) and the core's (`core/src/evil/align.rs`, used for searches of
  edom's buffers from the control Lisp, by evil's `:s` and align, and by `replace`). The
  core's `\w` was the `regex` crate's (it counts `_` and other connector punctuation),
  its `\s_` and `\s.` were its own sets, its named classes ASCII, and `\{,N\}` failed. It
  also found that C-05's shallow binding was not specified for guarded packages' threads
  (SEC-0081), and that `called-interactively-p` was true in every function a command's
  body called, where Emacs says nil.
- **Decision:**
  - **One dialect, elisp-lite's, with the standard syntax table.** The core's translator
    writes `\w`, `\W`, `\sw`, `\Sw` as letters, marks and digits (so `_` is a symbol
    constituent, as in Emacs's standard table and elisp-lite), the syntax classes `\s-`,
    `\s_`, `\s.`, `\s(`, `\s)`, `\s"`, `\s'`, `\s\`, `\s<`, `\s>` as elisp-lite's sets, the
    named bracket classes as elisp-lite's Unicode ones, and `\{,N\}` as `\{0,N\}`. What the
    `regex` crate cannot do is refused with `invalid-regexp`-style errors rather than
    approximated: backreferences ("Backreferences are not supported in a search of edom's
    buffers"), `\c`, `\=`. Strings and Lisp-side buffers keep backreferences, as Racket's
    matcher has them. The one residual is the boundaries: the `regex` crate has no
    lookaround, so in edom's buffers `\b`, `\B`, `\<`, `\>` are its Unicode word boundaries
    and `\_<`, `\_>` the same, which differ from elisp-lite's next to connector punctuation
    (`_`) and, for `\_<`, symbol characters (`-`, `+`, ...).
  - **Dynamic bindings live on the one cell.** A guarded package's code runs on a thread
    of its own while its caller waits (SEC-0081), so there is one Elisp thread of control
    at a time and C-05 stands: a binding made by the owner is seen by the package's code
    and one made by the package's code by the owner's code it calls, and each is undone on
    every exit that unwinds (return, signal, `throw`, break), on whichever thread it was
    made. A thread killed outright (its custodian shut down) does not unwind; its caller
    gets the "ended without returning" error.
  - **`called-interactively-p`** is true only in the body of the command entered
    interactively, at that body's own call depth: not in a function, lambda or command it
    calls (revises C-23's "Limits").
  - **Match data:** elisp-lite's stays one, as Emacs's is, since Emacs packages hand match
    data from callee to caller (`looking-at` wrappers); the control Lisp's is per principal
    (D-20 in `control-lisp.md`).
  - **out-of-scope.rkt** lists 29 tests (ts 2, llama 20, pcase 3, cl-lib 3, gv 1), each with
    a reason; a summary's out-of-scope count also takes in `:expensive-test` skips (the one
    of cl-seq in the 2026-11-19 measurements). C-11's "It is empty" is corrected.
- **Alternatives:** searching edom's buffers in Racket over a copy of the text (one
  translator, but decision 0155 removed the copy for speed); a backtracking engine in the
  core (`fancy-regex`: lookaround and backreferences, so one behaviour everywhere; a new
  dependency, for the owner to approve); Racket parameters for special variables (C-05's
  alternative: per-thread bindings would hide the owner's `let` from the package it calls,
  which Emacs code relies on).
