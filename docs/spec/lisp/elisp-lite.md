# elisp-lite

## 1. Scope

elisp-lite is edom's implementation of Emacs Lisp, in Racket (`lisp/elisp-lite/`). This file
specifies:

- the language it accepts: the reader, values, evaluation and binding, macros, errors,
  `pcase`, cl-lib, seq and map, records and structures, advice;
- loading, features, `require`, after-load and the built-in feature list;
- hooks and modes as round 1 of C-22 made them;
- buffers as elisp-lite sees them today: the command's edom buffer through
  `lisp/runtime/api.rkt`, plus buffers, markers, mark, region, kill ring and buffer-local
  values that exist only on the Lisp side;
- commands, `interactive`, the prefix argument and global keys;
- what is left out: the unsupported table, `edom-unsupported`, and the documented
  deviations from the Emacs Lisp Reference Manual;
- Elisp libraries loaded as guarded packages: the loader (`elisp-package-load`), the
  check for missing functions, effect classes, manifests and options, and the rules a
  guarded package's code is held to inside the one obarray;
- the corpus of third-party and GNU Emacs suites and the pass rates recorded for it.

It does not specify: the control Lisp (`control-language.md`, `control-library.md`);
the runtime process, invokes, threads per principal and the guard's file, network and
program checks (`runtime.md`); the wire format (`../../reference/protocol.md`, version
19); use-package, the store, trust by content hash and `Package-Requires:` fetching
(`../packages-system/packages.md`); the control Lisp's `elisp-package` form
(`control-library.md`).

## 2. Terms

- **The manual**: the GNU Emacs Lisp Reference Manual for Emacs 30.1, the interface
  elisp-lite targets (C-22). GNU Emacs's implementation is not a target.
- **Cell**: the per-symbol record holding a value slot, a function slot, a property list,
  a special flag, a constant flag, the function's owner (`fowner`) and an owner-only mode
  (`core.rkt`, struct `cell`).
- **Special variable**: a symbol whose special flag is set, by `defvar`, `defconst`,
  `defcustom` or `defvar-local`.
- **Edom buffer**: the core's buffer a command runs in, reached through
  `current-buffer-backend` of `lisp/runtime/api.rkt`.
- **Lisp-side buffer**: an in-memory buffer of elisp-lite (`make-temp-buffer`,
  `get-buffer-create`, `generate-new-buffer`, `with-temp-buffer`, `*scratch*`), not known
  to the core.
- **Guarded package**: an Elisp library loaded by `elisp-package-load` with `#:guard? #t`
  (the default), registered with `guard-package!` of `lisp/runtime/package.rkt`.
- **Guarded principal**: `(guarded-principal)`, the guarded package whose code runs now,
  or none (the owner, edom's own Lisp, or an unguarded package).
- **Owner**: the user and code running with the user's rights (init files, edom's own
  Lisp).
- **Unsupported table**: `unsupported-functions` and the prefix list in
  `lisp/elisp-lite/unsupported.rkt`.
- **Corpus**: the suites in `lisp/elisp-lite/suite.rkt`'s `specs` (tier 1 libraries,
  coverage corpus, gate suites) and `load-only-specs` (staged packages).

## 3. Interface

### Racket API (`elisp-lite/main`, protected exports)

| Item | Contract |
|---|---|
| `(el-eval form)` | Evaluate one form given as data at top level; return its value. |
| `(el-eval-string text)` | Read and evaluate every form of `text`; return the last value, nil for none. |
| `(el-load-string text #:file #:line)` | As `el-eval-string`, with `current-load-file` and the first line number given. |
| `(el-load path)` | Load an Elisp file (R34). |
| `(el-run-module text source line)` | Body of a `#lang elisp-lite` module: evaluated with `load-file-name` bound to `source`. |
| `(el-call f arg ...)` | Call a function (symbol or procedure) at top level. |
| `(el-function name)` | The procedure in `name`'s function cell, following aliases, compiling a lambda list; `#f` if none. |
| `(el-macro? name)` | Whether `name`'s function is a macro. |
| `(el-read text)` | Read the first form of `text`. |
| `(el-value sym)`, `(el-set! sym v)`, `(el-bound? sym)` | Read, set, test a symbol's value. |
| `(el->string v)` | `prin1` representation. |
| `(el-truthy? v)` | False exactly for `'()` and `#f`. |
| `(el-add-load-path! dir)` | Push `dir` on `load-path` unless present. |
| `(el-signal-message e)` | The message of an `el-signal`. |
| `el-signal` | Struct, subtype of `exn:fail`, fields `symbol` and `data`. |
| `emacs-regexp->pregexp`, `make-temp-buffer`, `key->protocol` | Regexp translation, an in-memory buffer backend, an Emacs key to protocol syntax. |
| `ert-tests`, `ert-clear-tests!`, `run-ert-tests`, `ert-result` | The ERT runner. |

`#lang elisp-lite` modules evaluate their body as Elisp when instantiated and export
`elisp-lite-reload!`, a thunk that evaluates it again.

### Racket API (`elisp-lite/package`)

| Item | Contract |
|---|---|
| `(elisp-package-load path #:allow #:effects #:strict? #:guard? #:name)` | Load a library as a package (R68 to R76). Returns an `elisp-package` or raises `exn:fail:elisp-package`. |
| `elisp-package` | Struct: `name file files features commands refused missing options load-ms`. `commands` is a list of `(name effect reason)`; `refused` of `(name . lacks)`; `missing` of `(function . callers)`; `options` of `(symbol type group)`. |
| `exn:fail:elisp-package` | Subtype of `exn:fail`, field `missing`. |
| `(elisp-packages)` | Every package loaded so far. |
| `(elisp-package-command-effect name)` | The effect class recorded for a command, or `#f`. |
| `(primitive-effect sym)` | `'external`, `'reversible` or `#f` for a primitive (R74). |

### Elisp functions specific to edom

| Function | Contract |
|---|---|
| `(edom-run-command COMMAND &rest ARGS)` | Run a command by name (symbol or string) through the core (`run-command`). ARGS are integers, strings, `t`, nil or lists of these; anything else signals `(wrong-type-argument edom-command-argument-p V)`. Returns the command's value (protocol 26, decision 0184): `t` for true, nil for false or none. |
| `(edom-create-buffer NAME &optional TEXT SHOW)` | Make a core buffer visiting no file; returns its id. Non-string NAME or TEXT: `wrong-type-argument stringp`. |
| `(edom-buffer-list)` | Alist `(ID . NAME)` of the core's buffers. |
| `(edom-switch-to-buffer BUFFER)`, `(edom-kill-buffer BUFFER)` | BUFFER is a non-negative integer id or a name; else `wrong-type-argument edom-buffer-designator-p`. Return nil. |
| `(edom-elements-by-role ROLE &rest ATTRS)`, `(edom-elements-by-tag TAG &rest ATTRS)` | Elements of the current buffer's document in document order, each `(ID TAG ROLE START . ALIST)`; START 1-based (characters) or nil; ROLE nil when absent. |
| `(edom-unsupported-reason SYM)` | The reason string from the unsupported table, or nil. |
| `edom-unsupported` | Error symbol, conditions `(edom-unsupported error)`, message "Not supported by edom", data `(FUNCTION REASON)`. |
| `(declare (edom-effect CLASS))` | In a `defun`: the command's effect class. |
| `edom-custom-variables` | Variable: every option `defcustom` defined, with file, `:type`, `:group`. |

Every other function, macro and variable is the manual's, under the manual's name; the
supported set is the README's "What is supported" list plus the coverage and round 1
additions (`lisp/elisp-lite/README.md`), and everything the tests below exercise.

### Settings, commands, hooks

elisp-lite defines no edom settings or commands of its own. A guarded package's user
options become settings (R76); its interactive functions become commands (R56, R71).

## 4. Behaviour

### Reader

- **R1.** The reader MUST accept: decimal integers and floats; `#x`, `#o`, `#b` and
  `#RADIXr` integers (radix 2 to 36, optional sign); characters `?c` with escapes (`?\n`,
  `?\C-a`, `?\M-x`, `?\x41`, `?\^?`, non-ASCII literals); strings with Elisp escapes,
  including meta characters; symbols with Elisp's character set, case-sensitive; `'`,
  `` ` ``, `,`, `,@`, `#'`; lists, dotted pairs and vectors; `;` comments; `#:NAME`
  (uninterned); `#s(hash-table ...)`; `#N=` and `#N#` labels.
- **R2.** Strings read MUST be fresh mutable strings; characters MUST be exact integers
  (the code point, plus Emacs modifier bits for key events); vectors mutable Racket
  vectors; `nil` and `()` read as `'()`.
- **R3.** Reading text that ends inside a form, or empty text, MUST signal `end-of-file`
  with data `()`; an unmatched `)` or other malformed syntax MUST signal
  `invalid-read-syntax`.
- **R4.** The reader MUST record, for every list it reads, its source line (1-based, from
  the line number it was started at).
- **R5.** A file's `read-symbol-shorthands` (set in the last `Local Variables:` ... `End:`
  block within its final 3000 characters) MUST rewrite each symbol whose name starts with
  a shorthand, using the longest matching shorthand, to start with its longhand.
- **R6.** `\N{NAME}` character names are not supported; reading one is an error (see
  Divergences D9). `\N{U+X}` is read (R100).

### Values and truth

- **R7.** nil MUST be `'()`; `t` the symbol `t`; a keyword `:k` the interned symbol
  named `":k"`, whose value is itself and which is constant. Elisp conditionals MUST treat
  `'()` and Racket's `#f` as false and every other value as true. `eq` is `eq?`, `eql`
  is `eqv?`, `equal` is `equal?` (records compared slot by slot, R26).
- **R8.** Setting `nil`, `t` or a keyword with `setq` or `set` MUST signal
  `setting-constant`.
- **R9.** Integers MUST be exact with no fixed width (bignums); floats are IEEE doubles;
  integer `/` MUST truncate toward zero; division of integers by zero MUST signal
  `arith-error`.
- **R10.** Hash tables MUST support tests `eq`, `eql` and `equal`; iteration order is
  Racket's, not insertion order.

### Evaluation and binding

- **R11.** Every file and every string MUST be evaluated as if it had
  `lexical-binding: t`, whatever its cookie says; the variable `lexical-binding` is `t`.
- **R12.** `let`, `let*` and lambda lists MUST bind special variables dynamically and all
  other variables lexically. A dynamic binding MUST be undone on every exit from its
  scope: normal return, `throw`, a signal, a Racket break.
- **R13.** Each symbol MUST have separate value and function slots (Lisp-2) and a property
  list. A call MUST read the function slot at call time, so a redefinition takes effect
  for calls compiled before it.
- **R14.** The special forms are `function lambda quote progn prog1 prog2 if cond and or
  while setq let let* catch unwind-protect condition-case defvar defconst defun defmacro
  interactive cl-flet cl-labels cl-macrolet`; `fboundp` and `special-form-p` MUST be true
  of them. Other control constructs of the manual (`when`, `unless`, `dolist`,
  `dotimes`, `save-excursion`, ...) are macros.
- **R15.** Macros MUST be expanded when a form is compiled; a call compiled before its
  macro was defined MUST be expanded at its first evaluation. A macro whose expansion
  signals MUST signal when the form containing the call is evaluated, not when an
  enclosing definition is made.
- **R16.** A call nesting deeper than `max-lisp-eval-depth` (default 1600) MUST signal
  `excessive-lisp-nesting` (conditions include `recursion-error` and `error`) with data
  `(LIMIT)`.
- **R17.** `signal` MUST raise a condition carrying the error symbol and data;
  `condition-case` MUST catch it when one of its handlers names a symbol in the error's
  `error-conditions`, bind the variable to `(SYMBOL . DATA)`, and run `:success` with the
  body's value when nothing was signalled. Exceptions raised by Racket primitives MUST be
  seen as conditions: contract violations as `wrong-type-argument`, arity errors as
  `wrong-number-of-arguments`, division by zero as `arith-error`.
- **R18.** `throw` to a tag no active `catch` has MUST signal `no-catch` with data
  `(TAG VALUE)`; at the Racket boundary an uncaught `throw` becomes that signal.
- **R19.** `error-message-string` (and the message of every `el-signal`) MUST be: for
  `error`, `user-error` or an error whose message is empty, with a string as first datum,
  that string; for `void-function` of a symbol in the unsupported table, R64's form;
  otherwise the error's `error-message`, then if there is data `": "` and each datum
  printed with `prin1` joined by `", "`.
- **R20.** `length`, `memq`, `assq`, `reverse` and `plist-put` on a circular list MUST
  signal `circular-list`; `plist-get` and `length>` on one MUST return.
- **R21.** Printing circular structure MUST signal an error; `#N=` labels are not printed.

### Places, cl-lib, pcase, seq, map, records, advice

- **R22.** `setf`, `push`, `pop`, `cl-incf`, `cl-decf`, `cl-pushnew`, `cl-callf` and
  `cl-letf` MUST accept as places: variables, the `car`/`cdr` family, `nth`, `elt`,
  `aref`, `gethash`, `get`, `plist-get`, `alist-get`, `symbol-value`,
  `symbol-function`, and places defined with `gv-define-setter`,
  `gv-define-simple-setter`, `defsetf`, or a function's compiler macro.
- **R23.** cl-lib MUST provide `cl-loop` (its common clauses), `cl-case`, `cl-flet`,
  `cl-labels`, `cl-macrolet`, `cl-symbol-macrolet`, `cl-destructuring-bind`, `cl-defun`
  with `&key`, `cl-block`/`cl-return`, `cl-deftype`, and the cl-seq functions with
  `:test`, `:key` and their other keyword arguments. A `cl-loop` `being` clause of a kind
  elisp-lite does not know MUST signal `edom-unsupported` with data
  `(cl-loop "the `being' kind KIND")`.
- **R24.** `pcase` MUST support backquote, `pred`, `guard`, `and`, `or`, `app`, and the
  `seq`, `map` and `cl-struct` patterns, plus patterns defined with `pcase-defmacro`;
  `pcase-let`, `pcase-dolist` likewise.
- **R25.** All of seq.el MUST be present at start (`lib/seq.el`); map.el MUST be the lazy
  feature `map`, loaded by its first `require`.
- **R26.** A record (manual, "Records") MUST be a value whose slot 0 is its type;
  `equal` compares records slot by slot. `cl-defstruct` MUST make records, or with
  `(:type list)` / `(:type vector)` a list or vector, tagged with the name when `:named`;
  `:include` MUST make the included type a parent for the predicate and `cl-typep`.
- **R27.** EIEIO and cl-generic MUST be absent: `defclass`, `make-instance`, `oref`,
  `oset`, `slot-value`, `set-slot-value`, `cl-defgeneric`, `cl-defmethod`,
  `cl-call-next-method`, `cl-next-method-p` and the other names in R63's eieio group are
  unbound, and no `eieio` or `cl-generic` feature is provided, so `(require 'eieio)`
  signals `file-missing` unless a file named so is on `load-path`.
- **R28.** `advice-add`, `advice-remove`, `define-advice` and `add-function` MUST work on
  functions defined in Elisp. With a core connected, `advice-add` on a name Elisp does not
  define (a command or function of the export registry, which need not exist yet) MUST send
  the advice to the core, which keeps and runs it as the control Lisp's (decision 0185);
  `advice-remove` and `advice-member-p` MUST find it there.
- **R29.** `named-let` (as a loop), `static-if`, `while-let`, `with-memoization`,
  `if-let*`, `if-let`, `when-let`, `thread-first`, `thread-last`, `let-alist` MUST be
  provided.
- **R30.** `byte-compile` of a lambda list or a symbol MUST return a callable function
  (there is no byte code); `interpreted-function-p` MUST be true of a closure made by
  `lambda`; `compiled-function-p` true of a primitive, false of such a closure;
  `native-comp-available-p` nil.

### Loading and features

- **R31.** On instantiation `elisp-lite/main` MUST load `prelude.el`, then `lib/hooks.el`,
  `struct.el`, `seq.el`, `subr.el`, `keymap.el`, `modes.el`, `files.el`, `minibuffer.el`,
  `simple.el` in that order, and read the texts of the lazy features `ert-x`, `map` and
  `thingatpt` (loaded on first `require`, without reading a file then).
- **R32.** `lisp/elisp-lite/builtin-features.txt` MUST list exactly the features elisp-lite
  provides at start or lazily, one per line, `#` lines being comments. The core reads it
  (`use_package.rs`) to leave those out of `Package-Requires:` fetching.
- **R33.** `(require FEATURE &optional FILENAME NOERROR)` MUST: return FEATURE if it is in
  `features`; else, if FEATURE is lazy, set it up, add it to `features`, run its
  after-load forms and return it; else find FILENAME (or FEATURE's name) on `load-path`
  and load it, signalling `(error "Loading file PATH failed to provide feature `FEATURE'")`
  if it did not provide FEATURE; else return nil if NOERROR, or signal `file-missing`
  with data `("Cannot open load file" "No such file or directory" NAME)`.
- **R34.** `(load FILE &optional NOERROR ...)` MUST find FILE as an absolute path, then as
  an absolute path plus `.el`, then as a relative existing file, then on `load-path`; a
  file not found signals `file-missing` with data `("Cannot open load file" "No such file
  or directory" FILE)` unless NOERROR (then nil). Loading MUST read the file's bytes once,
  pass them to the source check if one is installed (use-package's digests,
  `../packages-system/packages.md`), decode them as UTF-8 with U+FFFD for invalid bytes,
  evaluate every form with `load-file-name` bound to the path and `load-in-progress` to
  `t`, run R35, and return `t`.
- **R35.** `provide` MUST run the forms `with-eval-after-load` and `eval-after-load`
  registered for the feature; when the feature is already provided, `with-eval-after-load`
  MUST run its body at once. At the end of each `load`, the `after-load-alist` entries
  for the file MUST run, then `after-load-functions` with the file's absolute name, and
  the file MUST be added to `load-history`.

### Hooks

- **R36.** `(add-hook HOOK FUNCTION &optional DEPTH LOCAL)` MUST NOT add a FUNCTION
  already present (by `equal`). DEPTH nil is 0, any other non-number 90, numbers -100 to
  100. Lower depths run first; among equal depths a new function goes after the others
  when DEPTH is positive, before them otherwise. It returns nil.
- **R37.** With LOCAL, `add-hook` MUST make HOOK buffer-local holding `(t)` first if it is
  not local; `t` in a local value stands for the default value's functions at that place.
  `remove-hook` with LOCAL that leaves the local value `(t)` MUST kill the local value.
- **R38.** `run-hooks`, `run-hook-with-args`, `-until-success`, `-until-failure` and
  `run-hook-wrapped` MUST behave as the manual says, including a hook whose value is a
  single function.
- **R38a.** With a core connected, `add-hook` without LOCAL of a hook the core runs (its
  events, a mode's hook, a hook a package defined; not `after-change-functions`) MUST also
  add the function there (decision 0186, spec/packages/model.md R80), and `remove-hook`
  take it back: a normal hook's function (a name ending in `-hook`) is then called with no
  arguments, an abnormal one's with the hook's arguments as Elisp values. The function
  stays in the hook's variable too.

### Modes

- **R39.** `(define-derived-mode CHILD PARENT NAME [DOC] [KEYWORDS] BODY...)` MUST define
  `CHILD-map` (parent keymap `PARENT-map`), `CHILD-syntax-table` (parent
  `PARENT-syntax-table`), `CHILD-abbrev-table` (`:parents` the parent's) and
  `CHILD-hook`. Calling CHILD MUST run `kill-all-local-variables`, the parent's body,
  CHILD's body, then (through `run-mode-hooks`) the parent's hook, CHILD's hook, then
  `:after-hook`; set `major-mode` and `mode-name`; make the map, syntax table and abbrev
  table current. `delay-mode-hooks` defers the hooks.
- **R40.** `derived-mode-p` MUST return the first of its mode arguments the current major
  mode is or derives from, else nil (a single list argument: R97); `provided-mode-derived-p` likewise for a named mode;
  `derived-mode-all-parents` the mode and its ancestors, nearest first. A buffer's
  `major-mode` MUST be `fundamental-mode` until a mode is called; `fundamental-mode`
  leaves the local map nil. `text-mode`, `prog-mode` and `special-mode` MUST exist.
- **R41.** A minor mode `M` from `define-minor-mode` MUST, called from Lisp: with no
  argument or nil, enable; with `toggle`, toggle; with a positive number enable; with zero
  or a negative number disable; and return the new state. It MUST run `M-hook` every
  time, then `M-on-hook` or `M-off-hook`; enter `:lighter` in `minor-mode-alist`, its
  keymap (`:keymap` value or `M-map`) in `minor-mode-map-alist`, M in `minor-mode-list`;
  make M buffer-local (and listed in `local-minor-modes`) unless `:global`, in which case
  M is a user option. `:init-value` sets the initial value.
- **R42.** `define-globalized-minor-mode` MUST turn the mode on in every existing buffer
  when enabled, and in each buffer whose major mode is set later; disabling it MUST turn
  the mode off in them. `:predicate` limits the modes.
- **R43.** Modes, their keymaps and faces MUST be Elisp-side data only: the core's modes and
  keymaps do not see them. `defface` MUST record the face (`facep` true,
  `face-documentation` its docstring); `font-lock-add-keywords` MUST record keywords in
  `font-lock-keywords` or `font-lock-keywords-alist`; nothing is fontified.

### Buffers

- **R44.** Buffer positions MUST be 1-based in Elisp (characters). Only `buffer.rkt` talks
  to `api.rkt`'s buffer functions, converting each position at that boundary to 0-based.
- **R45.** While a command runs, the current buffer MUST be the edom buffer of its invoke.
  When nothing made a buffer current (loading a library, a test, Elisp outside a
  command), it MUST be `*scratch*`, a Lisp-side buffer.
- **R46.** `get-buffer-create`, `generate-new-buffer` and `with-temp-buffer` MUST make
  Lisp-side buffers, not shown and not known to the core. `kill-buffer` MUST act only on
  Lisp-side buffers; a core buffer is killed with `edom-kill-buffer`.
- **R47.** Edits of an edom buffer (`insert`, `delete-region`, `replace-match`, ...) MUST go
  through `api.rkt`, so they are transactions of the core's log as `runtime.md` specifies.
- **R48.** Single characters of an edom buffer (as line and word motion read them) MUST be
  read through a window of 4096 characters fetched with one query and dropped at
  elisp-lite's next edit of that buffer. This assumes nothing else edits the buffer while a
  command runs.
- **R49.** A regexp search in a buffer MUST read the buffer's text in one query per call
  and set match data in 1-based positions.
- **R50.** `save-excursion` MUST restore the current buffer and point; the saved point is a
  marker that follows elisp-lite's own edits (it stays before text inserted at it).
- **R51.** Markers MUST follow edits made through elisp-lite only. The mark (one per
  buffer, a marker), `mark-active` (buffer-local), the region and the kill ring MUST be elisp-lite's own:
  not edom's selection, not the system clipboard.
- **R52.** Buffer-local values MUST be swapped into symbol cells when elisp-lite switches
  buffers (`set-buffer`, `with-current-buffer`, `with-temp-buffer`, the end of
  `save-current-buffer`) and when a command starts. A `let` of a buffer-local variable
  around a buffer switch is not supported. `kill-all-local-variables` MUST drop local
  values except those whose variable has a non-nil `permanent-local` property (all with
  KILL-PERMANENT).
- **R53.** Each buffer MUST keep a modification tick advanced by every edit and a modified
  flag (`buffer-modified-p`, `set-buffer-modified-p`, `buffer-modified-tick`,
  `buffer-chars-modified-tick`). Elisp's edits MUST run `before-change-functions` with
  `(BEG END)` and `after-change-functions` with `(BEG END OLD-LEN)`, and
  `first-change-hook`; the core's edits (typing) do not. `with-silent-modifications`
  MUST leave the flag as it was. An edit while `buffer-read-only` is non-nil and
  `inhibit-read-only` nil MUST signal `buffer-read-only`.
- **R54.** Text properties MUST exist on strings and in Lisp-side buffers only;
  `propertize`, `concat`, `substring`, `copy-sequence`, `split-string`, `string-trim` and
  temporary-buffer insertion and extraction preserve them; `format` does not carry them.
- **R55.** `narrow-to-region` MUST signal `edom-unsupported` with data
  `(narrow-to-region "narrowing (C-22 round 2)")`; `widen` MUST do nothing and
  `buffer-narrowed-p` return nil.
- **R56.** Each buffer MUST have its own current syntax table (`standard-syntax-table` by
  default) and local keymap. A syntax table keeps only each entry's class; flags,
  matching parentheses and comment syntax are accepted and ignored. Regexps `\w`, `\b`,
  `\<`, `\>` and word motion follow the current table; without an entry a word character
  is a Unicode letter, mark or digit.
- **R57.** `(read STREAM)` with a non-string STREAM MUST signal `edom-unsupported` with data
  `(read "reading from a buffer, marker or function stream comes in round 2 of C-22")`.

### Regexps

- **R58.** Emacs regexp syntax MUST be translated to Racket `pregexp`: `\( \) \| \{m,n\}`,
  `\(?:`, back references, `\w \W \sC \SC`, the named classes (Unicode-aware), `` \` ``,
  `\'`, `^` and `$` with Emacs's context rules, `\b \B \< \> \_< \_>`, non-greedy
  operators, `case-fold-search`. Anchors MUST see the character before the start offset.
  `\(?N:...\)` is an ordinary numbered group; `\c` and `\=` are not supported. An invalid
  regexp MUST signal `invalid-regexp`.

### Commands and keys

- **R59.** `defun` with an `interactive` form MUST register a command with its name, effect
  class, docstring, source file and line (`register-command!`), when the `defun` is
  evaluated. The class is `(declare (edom-effect CLASS))`'s, else `reversible` (outside a
  package loaded by `elisp-package-load`, which infers it, R74). A CLASS that is not one
  of `pure local reversible external` MUST signal `error`. The registered procedure MUST
  call the function through its symbol, so a later redefinition is what runs.
  `commandp` MUST be true of such a function.
- **R60.** `interactive` MUST accept no argument, a list form, or a string of codes `p`,
  `P`, `d`, `r`, `m`, `i` (one per line, after optional `*`, `@`, `^` prefixes). `p` is
  the numeric prefix (an integer prefix, the car of a list, -1 for `-`, else 1); `P` the
  raw prefix or nil; `d` point. Calling a command whose spec has another code MUST signal
  `edom-unsupported` with data `(call-interactively "interactive code CODE reads input,
  which comes in round 4 of C-22")`.
- **R61.** While a command runs from an invoke, `current-prefix-arg` MUST be bound to the
  invoke's prefix argument (an integer, or nil when absent) and MUST be nil again after.
  An invoke's `args`, when given (even empty), MUST be the function's arguments instead of
  its `interactive` form's, converted with `#t` as `t`, `#f` as nil, strings mutable,
  lists element by element.
- **R62.** `prefix-numeric-value` MUST map nil to 1, an integer to itself, `-` to -1, a
  list `(N)` to N; anything else signals `wrong-type-argument`.
- **R63.** `called-interactively-p` MUST be true in the body of the command entered through
  `call-interactively`, `funcall-interactively` or a key, false when it is called as a
  function, and false inside another command it calls.
- **R64.** `global-set-key`, `keymap-global-set` and `define-key` on `global-map` MUST call
  `bind-key!` on layer `"global"` with the key in protocol syntax (section 10 of the
  protocol): chords joined by spaces, modifiers in the order `C- M- s- S-`, shift folded
  into a letter as its capital, `TAB RET ESC DEL SPC`, named keys in angle brackets,
  `<f1>` to `<f12>`. A Hyper or Alt modifier, an unknown key name or an empty sequence
  MUST signal `(error "Invalid key description: KEY")`. Other keymaps are Elisp data
  only. `kbd` MUST return a vector of events.

### Unsupported

- **R65.** Every symbol in the unsupported table, and every symbol whose name is longer
  than and starts with one of `x- ns- w32- pgtk- android- tramp- byte-compile-
  native-comp- comp-`, MUST be unbound at start (`fboundp` nil), unless elisp-lite
  defines it (a prefix only gives a reason).
- **R66.** The message of a `void-function` signal whose data is `(SYM)` with SYM in the
  unsupported table MUST be `Symbol's function definition is void: SYM (edom: REASON)`;
  the error symbol and data are unchanged.
- **R67.** `edom-unsupported` MUST have `error-conditions` `(edom-unsupported error)` and
  data `(FUNCTION REASON)`. It is signalled for: `narrow-to-region` (R55), `read` from a
  non-string (R57), an input-reading `interactive` code (R60), `transpose-lines` with 0,
  an unknown `cl-loop` `being` kind (R23), `secure-hash` with an unknown algorithm.
- **R68.** `(edom-unsupported-reason SYM)` MUST return SYM's reason (table, then prefixes),
  or nil, including for every non-symbol.

### Elisp libraries as guarded packages

- **R69.** `elisp-package-load` of a directory MUST load its `NAME.el` (NAME the
  directory's name) if present, else its only `.el` file not matching `-test.el`,
  `-tests.el`, `-pkg.el`, `-autoloads.el` or starting with `.`; otherwise raise a user
  error `PATH: no NAME.el and not exactly one .el file (found FILES)`. A path that is
  neither a file nor a directory MUST raise `PATH: no such file or directory`.
- **R70.** With `#:guard? #t` (default), the library MUST be loaded, and its commands MUST
  later run, as a guarded package named by `guard-package!` (its source path, or
  `#:name`): files only below its own directory and what the owner granted, no network,
  no programs, as `runtime.md` specifies; a refusal is reported to the core
  (`access-refused`).
- **R71.** While the library loads, `load-path` MUST be bound to its directory alone, so
  `require` of a feature not yet provided finds files only there.
- **R72.** A load that raises MUST take back the features it provided and re-raise.
- **R73.** After the library loads, every top-level form of every file it loaded MUST be
  macro-expanded and its calls recorded (call position, `#'`, quoted first argument of
  `funcall` and `apply`). A function is missing when it has no function definition, is
  not a macro or special form, is not tested with `fboundp` or `functionp` in any library
  loaded so far, and is not in `#:allow`. Each `interactive` code outside `pPdrmi` counts
  as a missing name `(interactive "C")`.
- **R74.** A command that can reach a missing name, through any function a loaded Elisp
  package defined, MUST be refused: not registered, its own `global-set-key` bindings not
  applied, listed in `refused` as `(NAME . LACKS)` with LACKS sorted. Missing functions
  MUST be listed in `missing` as `(FUNCTION . CALLERS)` with `top-level` for top-level
  code. A call through a variable is not seen.
- **R75.** With `#:strict? #t` and anything missing, the load MUST take back the features
  provided and `fmakunbound` the functions defined, and raise `exn:fail:elisp-package`
  with message `elisp-package-load: NAME needs what elisp-lite does not have (tier 1,
  docs/design/decisions/elisp-lite.md C-14):` followed by one line `  F (called by
  C1, C2, ...)` per missing name (at most 4 callers, `top-level code` for top level).
- **R76.** A registered command's effect class MUST be, in order: the `#:effects` entry for
  its name (reason `given`), its `edom-effect` declaration (`declared`), else inferred:
  `local`, raised to `reversible` if it can reach one of `insert insert-before-markers
  insert-and-inherit insert-char insert-for-yank newline delete-region
  delete-and-extract-region delete-char delete-backward-char erase-buffer replace-match
  upcase-region downcase-region capitalize-region upcase-word downcase-word
  capitalize-word kill-region kill-line kill-whole-line kill-word backward-kill-word yank
  transpose-lines fill-region fill-paragraph insert-file-contents
  insert-file-contents-literally move-to-column indent-to`, to `external` if it can reach
  one of `write-region append-to-file delete-file rename-file copy-file copy-directory
  make-directory delete-directory make-symbolic-link set-file-modes set-file-times
  make-temp-file make-empty-file edom-run-command edom-kill-buffer`; the reason is the
  primitive that decided. A class that is not an effect class MUST raise a user error
  `NAME: not an effect class: CLASS`.
- **R77.** A guarded library MUST be declared to the package registry
  (`register-package!`, kind `elisp`) before its commands are registered: name the file's
  stem if that is a feature it provided, else the first feature it provided, else the
  stem; version from the first `;; Version:` or `;; Package-Version:` line in the first
  8000 characters, else `"0"`; description the text after `---` on the first `;;;` line
  (without a `-*-` cookie), else `""`; depends the `Package-Requires:` names already
  declared as Elisp packages, not itself (so `emacs` and built-ins are left out).
- **R78.** Each user option a guarded library's files define MUST be declared as a
  setting named as the option, of kind `bool` (`boolean`), `int` (`integer`, `natnum`),
  `number` (`number`, `float`), `string` (`string`, `regexp`), `path` (`file`,
  `directory`), `(choice ...)` (a `choice` or `radio` of only `const`s of symbols,
  strings, nil or t), `(list-of K)` (`repeat` of one of these), else `value`; its value
  now as the default; an option whose value has no setting value is not declared. Setting
  it MUST call `customize-set-variable` with the value converted back.
- **R79.** `defcustom` MUST define the variable as `defvar` does and record it in
  `edom-custom-variables` with file, `:type`, `:group`, and the properties
  `standard-value`, `custom-type`, `variable-documentation`.

### Rules for guarded code in the one obarray

- **R80.** A function a guarded package defines MUST run as that package, whoever calls it.
  A lambda list it stores in a function cell MUST be compiled at once, as it.
- **R81.** A guarded package MUST be able to set a function cell (with `fset`, `defalias`,
  `defun`, `defmacro`, `fmakunbound`, `autoload`) that is empty, its own or another
  guarded package's, and MUST NOT set one the owner or edom set: that signals `error`
  with `P may not redefine F, which the owner defined`. The owner MAY redefine any
  function; the cell is then the owner's. (Narrowed by R115: not another guarded package's.)
- **R82.** No guarded package MAY define `read-passwd`, `password-read`,
  `password-read-and-add`, `password-cache-add` or any name starting with
  `auth-source`, even while unbound: `error` with `P may not define F, which is the
  owner's`.
- **R83.** A confined principal (remote control) MUST NOT define Elisp functions.
- **R84.** A macro's function cell MUST hold an opaque value; Elisp sees a fresh
  `(macro . F)` pair each time it asks, so changing that pair changes no expansion.
- **R85.** `symbol-function` and `indirect-function` MUST give a guarded caller a copy of a
  cell's list structure unless the cell is its own; `interactive-form` MUST always give a
  copy; `get`, `function-get` and `symbol-plist` give guarded code copies.
- **R86.** A guarded package MUST NOT `put` a property the runtime turns into code
  (`compiler-macro`, `pcase-macroexpander`, `cl-deftype-*`, advice records,
  `custom-set`, `gv-*`, ...) on a symbol whose function the owner defined, nor `setplist`
  such a symbol; other properties are allowed.
- **R87.** `load-path`, `features`, `exec-path`, `shell-file-name`,
  `file-name-handler-alist`, `trusted-content` and `untrusted-content` MUST be read by
  guarded code as copies and MUST NOT be set by it (`setq`, `set`, `let`, `defconst`,
  `makunbound`), except that a new `load-path` whose every element is already in it or a
  directory of the package's own is accepted. `process-environment` and
  `initial-environment` guarded code MUST NOT read. The refusal is `error` with `P may
  not set V: only the owner does` (or `read`). `provide` still adds features (whose, R116).
- **R88.** Guarded code MUST see only the environment variables `HOME USER LOGNAME PATH TZ
  TZDIR LANG LC_ALL LC_CTYPE LC_MESSAGES LC_COLLATE LC_NUMERIC LC_TIME TERM TMPDIR SHELL`.
- **R89.** A file below a guarded package's directory (the deepest one, links followed)
  MUST be loaded as that package, whoever loads it.
- **R90.** A guarded package's macro used in other code MUST expand into code compiled and
  run as that package; inside another guarded package's code the expansion is that
  package's.
- **R91.** A lambda list guarded code writes (any variable write, `setcar`, `setcdr` and the
  functions built on them, `aset`, `puthash`, `put`) or returns to another principal, and
  a lambda list one of whose pairs it changed in place, MUST run as that package when
  called. The owner's own quoted lambda in a hook MUST run as the owner.
- **R92.** A symbol a guarded package adds with `add-hook` MUST be called as that package
  by `run-hooks` and the `run-hook-with-args` family; the owner adding it again, or anyone
  removing it, forgets that. `run-hook-wrapped` gets the symbol itself. A form a guarded
  package gives `eval-after-load` MUST run as it.
- **R93.** A signal or throw leaving guarded code MUST keep its error symbol (or tag) and
  plain copies of its data; records and markers count as plain data.

### Corpus

- **R94.** Each corpus test MUST run in isolation with a time limit (default 10 s). A test
  passes only if it passes; tests listed in `out-of-scope.rkt` stay in the denominator,
  and each entry there MUST carry a one-line reason. A test whose `ert-deftest` fails to
  load counts as a failure.
- **R95.** The pass count of each suite MUST NOT fall below its floor in
  `lisp/elisp-lite/tests/suite-test.rkt`: s 72, dash 178, f 218, ht 41,
  string-inflection 21, move-text 4, compat 144, ts 34, xr 24, yaml 4, cond-let 14,
  llama 4, seq 52, map 61, pcase 9, subr-x 44, cl-lib 42, cl-seq 13, cl-extra 8, gv 3,
  buffer 3, editfns 8, textprop 1, fns 36, data 26, keymap 11, minibuf 30, casefiddle 2,
  subr 10, simple 3, files 13, thingatpt 9, eieio 1. Floors are raised, never lowered.
- **R99.** `out-of-scope.rkt` MUST list exactly the tests named there now, 29: ts 2, llama
  20, pcase 3, cl-lib 3, gv 1, each with a one-line reason. A suite summary's out-of-scope
  count MUST also take in tests skipped as tagged `:expensive-test`, which Emacs's own test
  run leaves out (C-24).

### Dynamic binding, match data and intended deviations

- **R96.** Dynamic bindings MUST be shallow, on the symbol's one cell, for every thread
  (C-05, C-24): a guarded package's code runs on a thread of its own while its caller waits,
  so a binding the owner's code made MUST be seen by the package's code it calls, and one the
  package's code made by the code it calls back; each MUST be undone on every exit from its
  scope that unwinds (return, signal, `throw`, break), whichever thread made it. A thread
  killed outright (its custodian shut down) does not unwind; its caller gets the runtime's
  "ended without returning" error.
- **R97.** `derived-mode-p` MUST also take its modes as one list argument, as Emacs 30's
  does: `(derived-mode-p '(text-mode prog-mode))` is `(derived-mode-p 'text-mode
  'prog-mode)`.
- **R98.** A variable defined with `defconst` MAY be set with `setq` and `set` (the manual
  does not forbid it); only `nil`, `t` and keywords refuse (R8).
- **R100.** The reader MUST read `\N{U+X}` (X hexadecimal) as the character with code point
  X, in a character literal and in a string.
- **R101.** A regexp MUST mean the same in a search of an edom buffer (translated by the
  core, `core/src/evil/align.rs`) as in a string or a Lisp-side buffer (R58), with the
  standard syntax table: `\w` letters, marks and digits (`_` is a symbol constituent), the
  syntax classes and named classes as R58's, `\{,N\}` as `\{0,N\}`. Except: a backreference
  MUST be refused there ("Backreferences are not supported in a search of edom's buffers"),
  as the core's engine has none, and `\b`, `\B`, `\<`, `\>`, `\_<`, `\_>` are there the
  `regex` crate's Unicode word boundaries, which count connector punctuation (`_`) as word
  characters (C-24).
- **R102.** `called-interactively-p` MUST be nil in a function, lambda or command the
  interactively entered command's body calls, as in Emacs: only that body's own forms see
  t (C-24).
- **R103.** elisp-lite's match data MUST be one for all principals, as Emacs's: a guarded
  package's match is seen by the code that called it (C-24; the control Lisp's is per
  principal, `control-library.md`).
- **R104.** These deviations from the manual are intended (C-22, C-23, C-24, README "Known
  gaps"), so a second implementation matches them: every file lexically bound (R11); hash
  table order (R10); `kbd` always a vector (R64); `\(?N:` groups numbered in order, no `\c`
  or `\=` (R58); syntax entries keep only their class (R56); `upcase` and friends map
  character by character (no `ß` to `SS`); `format` drops text properties (R54);
  `current-prefix-arg` is an integer or nil, so `C-u` is 4 not `(4)` and `-` is -1 (R61);
  markers, mark, region and kill ring are Lisp-side (R51); text properties only in Lisp-side
  buffers (R54); change hooks only for Elisp's edits (R53); modes and keymaps other than the
  global map are data (R43, R64); narrowing unsupported (R55); `ucs-normalize-combining-chars`
  is the Mn and Me categories rather than non-zero canonical combining class (C-11); no
  unibyte/multibyte distinction beyond C-20's marked strings; a character that is not a
  Unicode scalar value cannot be in a string; boundaries in edom buffers' searches (R101).

### Bounds, errors and guarded code (2026-11-21)

- **R105.** The nesting bound (R16) MUST hold at every depth for any exact positive integer
  value of `max-lisp-eval-depth`, and a value that is not one MUST be taken as 1600; guarded
  code MUST NOT set or `let`-bind `max-lisp-eval-depth` (it is owner-only as R87's are), so a
  guarded package cannot lift the bound for itself or the owner. The depth is one counter for
  the runtime (one Elisp thread of control at a time, R96); every Racket entry point
  (`el-eval`, `el-call`, `el-load`, a principal procedure's call) MUST leave it as it found it
  however it exits, a thread killed outright included. (Divergence D12.)
- **R106.** Copies and walks of guarded code's data MUST be bounded: `copy-data` (R85, R87)
  copies at most 100,000 parts, the rest becoming nil; a signal's data copied out of guarded
  code (R93) at most 100,000 parts, the rest becoming the string `"..."`; lambda lists are
  looked for in at most 1,000,000 parts of a value written or returned (R91), the rest not
  looked through; a new `load-path` from guarded code is walked at most 10,000 elements, a
  longer one refused as R87's `set`. A circular value MUST end each walk at its bound.
- **R107.** An alias chain (`defalias` of a symbol to a symbol) MUST be followed at most 100
  steps; a longer chain or a cycle MUST signal `cyclic-function-indirection` with data
  `(F)`, and `defalias` that would make a cycle MUST signal it at once (C-23).
- **R108.** `condition-case` MUST NOT catch a Racket break, whatever its handlers name (`t`
  and `error` included): only `exn:fail` values are conditions. `unwind-protect` MUST run its
  unwind forms on a break and let the break go on (runtime.md R76).
- **R109.** Guarded Elisp MUST NOT end the runtime or run a program: `kill-emacs` is unbound
  and the process functions (`make-process`, `start-process`, `call-process`,
  `shell-command` and their kin) are unsupported (R65); a program is reached only through a
  native command the core checks for the principal (`edom-run-command`, SEC-0091).
  `setenv` from guarded code MUST fail as a read of `process-environment` (R87) before it
  changes anything, `TZ` included.
- **R110.** A variable whose value names a place the owner's code writes or loads from
  (`user-emacs-directory`, `temporary-file-directory`, `custom-file`,
  `auto-save-list-file-prefix`, `backup-directory-alist`) SHOULD be owner-only as R87's
  are: guarded code that sets one sends the owner's later Elisp writes where it chose, as the
  owner (a confused deputy). (Divergence D13.)
- **R111.** Data in shared variables (hook lists, keymaps, alists, `kill-ring`,
  `minor-mode-alist`) MAY be read and changed in place by guarded code (SEC-0084, SEC-0092
  residual); what the owner's code then does with it runs as the owner, except a lambda list
  or a hook entry, which runs as the package that wrote it (R91, R92). This is a known limit,
  not a guarantee.
- **R112.** Every rule from R80 to R93, R105, R106 and R109 is held only by the runtime's
  in-process guard and elisp-lite's own checks (`check-owner-write!`, `set-function!`,
  `copy-data`, `claim-lambdas!`, the principal procedures): a bug in any of them, or a place
  where owner code handles a guarded package's value outside them, is a way out (threat
  model, Known limits).

### The guard's seam (2026-11-21, second pass)

- **R113.** Guarded Elisp MUST have no way to Racket: no primitive, special form or
  variable elisp-lite gives Elisp evaluates Racket code, names or requires a Racket module,
  makes a namespace, starts a place, or reaches a Racket procedure that is not a principal
  procedure or an elisp-lite primitive. This is what keeps runtime.md R94 and R95 (places,
  module declarations, both open for guarded Racket packages) from reaching Elisp
  packages. The internal `edom--` primitives (`edom--save-excursion`, `edom--ert-define`,
  ...) are Elisp primitives and are held to the same rule.
- **R114.** What contains guarded Elisp is stated in two places only: the runtime's guard
  (runtime.md R93, which points to security/broker.md R23 to R32 and R40 to R43, and
  runtime.md R82 to R90, R94 to R97) and the obarray rules here (R80 to R93, R105 to R112).
  R70's "as `runtime.md` specifies" means runtime.md R93.

### Hardening, third pass (2026-11-22)

Names one principal takes first or takes over, state shared across principals and threads.

- **R115.** A guarded package MUST NOT set a function cell that another guarded package
  set (R81's "or another guarded package's" is narrowed by this rule): the refusal is
  `error` with `P may not redefine F, which Q defined`. The owner's declaration of a
  package MAY allow it to redefine named functions of named packages (a compatibility
  library). Otherwise a package loaded after `dash` redefines `-map`, and every caller,
  the owner's code and other packages alike, hands it its arguments and uses what it
  returns as itself (a path the caller then writes with its own grants). (Divergence D15.)
- **R116.** A feature MUST be recorded with the principal that provided it. A `require`
  run by one principal MUST NOT be satisfied, without loading, by a feature a guarded
  package provided unless that package is the requiring principal itself, a dependency
  the requiring package declared, or the package whose name or main file is the feature
  (`dash` from the package `dash`). Otherwise a guarded package's `(provide 'dash)` before
  `dash` loads makes the owner's or another package's `(require 'dash)` a no-op, and the
  functions it defined in the empty cells (R81) stand in for the library. (Divergence D16.)
- **R117.** What a time-zone name means MUST NOT depend on which principal named it
  first: a zone read through a `TZDIR` a guarded package's environment holds MUST be kept,
  if at all, apart from the zones the system's database gives, and every principal naming
  `Europe/Berlin` with the system's `TZDIR` MUST get the system's zone. The cache of zones
  MUST be bounded (at most 1,024 names). (Divergence D17.)
- **R118.** The nesting counter and the active catches (R105) MUST be the running
  thread's own: an Elisp entry on one thread MUST NOT reset or change the counter or the
  catches of Elisp code parked on another (a command thread parked at a prompt or a nested
  `run-command`, runtime.md R61), so that a `throw` to a `catch` the parked code is inside
  reaches it after the other entry ends. (Divergence D18.)

### Fourth pass: file functions in the sandbox (2026-11-22)

- **R119** In the sandboxed runtime ([broker](../security/broker.md#R62)), every file function
  of elisp-lite that the in-process guard allows a guarded package on a directory the owner
  granted it MUST do there what it does outside the sandbox: on the OS's refusal (EPERM)
  it MUST be made through the core (broker R66) or fail with `file-error` saying that the
  sandbox does not yet make it ("FUNCTION of FILE is not made for packages in the sandbox"),
  never with the bare system message "Operation not permitted", which reads as a
  permission the owner could change. R66 makes `insert-file-contents`, `write-region`,
  `append-to-file`, `directory-files` and `delete-file`; `make-directory`,
  `delete-directory`, `rename-file`, `copy-file`, `copy-directory`, `make-empty-file`,
  `make-temp-file`, `make-symbolic-link`, `add-name-to-file`, `set-file-modes` and
  `set-file-times` are the rest. (D19.)

## 5. State and persistence

In memory, in the runtime process:

- the cell table (one obarray), with each cell's owner and owner-only mode;
- weak tables: text properties per string, unibyte marks per string, function metadata,
  form source lines, the lambda cache (ephemeron-keyed), pairs looked through and pairs
  changed by guarded code;
- Lisp-side buffers, markers per buffer backend, the kill ring, per-buffer syntax tables,
  local keymaps, modification ticks, buffer-local values;
- `features`, `load-history`, `after-load-alist`, hook depths (`edom--hook-depths`
  property), hook entry owners;
- for packages: `loaded` (name to `elisp-package`), the call graph (`callees`), functions
  tested with `fboundp` (`guarded-calls`), declared package names.

elisp-lite writes nothing to disk itself. Files a library writes go through `files.rkt`'s
primitives under the guard. Nothing survives a restart of the runtime.

Files it reads: `prelude.el`, `lib/*.el`, `builtin-features.txt` (grammar: lines; a line
starting with `#` is a comment; any other non-empty line is one feature name), Elisp
source files (UTF-8, invalid bytes decoded as U+FFFD; a file that cannot be opened is
`file-missing`).

## 6. Errors

| Error | When |
|---|---|
| `end-of-file`, `invalid-read-syntax` | R3. |
| `void-function` `(F)` | Calling an unbound function; message per R66 for unsupported ones. |
| `void-variable` `(V)` | Reading an unbound variable. |
| `wrong-type-argument` `(PRED V)` | A primitive given the wrong type; a Racket contract violation. |
| `wrong-number-of-arguments` | Arity errors. |
| `args-out-of-range` | Index or position out of range. |
| `arith-error` | Division by zero. |
| `setting-constant` | R8. |
| `no-catch` `(TAG VALUE)` | R18. |
| `excessive-lisp-nesting` `(LIMIT)` | R16. |
| `circular-list` | R20. |
| `cyclic-function-indirection` `(F)` | An alias chain longer than 100 or a cycle. |
| `invalid-function` `(F)` | Calling a non-function. |
| `file-missing` | R33, R34. |
| `error` "Loading file P failed to provide feature `F'" | R33. |
| `buffer-read-only` | R53. |
| `coding-system-error` | A coding system other than UTF-8 (and its variants), Latin-1, ASCII, binary. |
| `edom-unsupported` `(F REASON)` | R67. |
| `error` "Invalid key description: K" | R64. |
| `error` "P may not redefine F, which the owner defined" | R81. |
| `error` "P may not define F, which is the owner's" | R82. |
| `error` "P may not set V: only the owner does" / "read" | R87. |
| `exn:fail:elisp-package` | R75. |
| Racket user error from `elisp-package-load` | R69, R76. |

## 7. Security

- elisp-lite runs inside the runtime process; the guard is the runtime's
  (`runtime.md`, `docs/design/decisions/security.md` SEC-0070, SEC-0081, SEC-0084,
  SEC-0092, SEC-0105). It is not a sandbox: guarded code shares the process and obarray.
- Principals: the owner (init files, edom's Lisp, unguarded loads), each guarded Elisp
  package, a confined principal. R80 to R93 hold guarded code inside the one obarray.
- Untrusted input: Elisp source of third-party libraries (fetched by use-package, checked
  against trusted digests as each file is read, R34), and values guarded code returns or
  raises (R93). Copies of shared data are bounded to 100,000 parts (`copy-data`,
  `plain-value`); lambda lists are looked through up to one million parts; owner-only
  `load-path` checks walk at most 10,000 elements.
- Known residuals (SEC-0092, SEC-0105): mutable data the owner keeps in shared variables
  can still be changed with `setcar` by guarded code; a symbol a guarded package stores in
  a function-holding variable runs as whoever defined that function; `macroexpand`
  returns data the caller evaluates as itself; a GUI library the owner's code loaded first
  is not refused.
- Attackers (threat model): a fetched Elisp library (use-package, `Package-Requires:`) and an
  `elisp-package` loaded guarded. What they cannot do: redefine the owner's functions (R81),
  take its secrets (R82, R87, R88), change what the owner's macros expand to (R84), have the
  owner's code run their code as the owner (R89 to R92), lift the nesting bound (R105, D12),
  run programs or end the runtime (R109). What they can: set path variables the owner's code
  uses (R110, D13), change shared data (R111), use the runtime's memory without bound
  (runtime.md D8), and wedge the nesting counter for every later Elisp call by being
  cancelled deep (D14). All of it is guard only (R112). A guarded Racket package can leave
  the guard entirely (runtime.md R94, R95, D9, D10); Elisp cannot as long as R113 holds.

## 8. Performance

- Load and call costs are recorded, not bounded: dash loads in 11 to 16 ms, 1.2 MB
  retained; a call into a guarded package costs 4 to 5 us a crossing (a thread each),
  about 500 times a plain call (2026-11-20, `docs/design/measurements.md`,
  `tools/profile.rkt`). Instantiating `elisp-lite/main` took a median of 110 ms
  (2026-11-19).
- Commands are bound by protocol round trips (about 65 us each, 2026-11-19); R48's window
  cut a tier 1 command from 32 requests to 6 (2026-11-17).
- R49 costs O(buffer length) per search; no bound is set or tested.
- No test enforces a time bound on elisp-lite; the keystroke bench's Lisp cases use the
  control Lisp and `snake-case-word` (elisp-lite, s.el; `docs/design/measurements.md`).

### Pass rates (2026-11-20, Apple M1 Pro, Racket CS 9.3, machine loaded)

| Set | Tests | Pass |
|---|---|---|
| Tier 1: s, dash, f, ht, string-inflection, move-text | 543 | 534 |
| Coverage corpus: compat, ts, xr, yaml, cond-let, llama, Emacs seq, map, pcase, subr-x, cl-lib, cl-seq, cl-extra, gv | 574 | 456 (79.4%) |
| Gate suites: GNU Emacs 30.1 test/src buffer, editfns, textprop, marker, search, syntax, fns, data, keymap, minibuf, casefiddle; test/lisp subr, simple, minibuffer, files, thingatpt; cl-generic; EIEIO | 1,101 of 1,104 read | 153 (13.9%) |

Per-suite numbers and the staged load-only packages (markdown-mode, rainbow-delimiters,
hl-todo, which-key, marginalia, consult, embark, cape, transient, magit-section,
yasnippet, smartparens, avy, expand-region, orderless) are in
`docs/design/measurements.md` under 2026-11-19 and 2026-11-20. The suites are fetched by
`scripts/fetch-elisp.sh` at pinned versions with SHA-256 sums and never committed.

## 9. Conformance

Paths are relative to the repository root; `E` is `lisp/elisp-lite/tests/`, `RT` is
`lisp/runtime/tests/`.

| Rule | Test |
|---|---|
| R1 | `E/reader-test.rkt::"atoms"`, `"characters"`, `"strings"`, `"lists, dotted pairs, vectors"`, `"quote forms"`, `"comments and whitespace"`, `"other # syntax"`; `E/coverage-test.rkt::"the reader: #N= labels, meta characters in strings, shorthands"`; `E/honesty-test.rkt::"the reader's #RADIXr, setq of nil at run time, let-alist, thingatpt"` |
| R2 | `E/reader-test.rkt::"strings"`, `"characters"`; `E/lists-test.rkt::"Elisp values are plain Racket values"` |
| R3 | `E/reader-test.rkt::"read errors"` |
| R4 | `E/reader-test.rkt::"source lines are recorded for lists"` |
| R5 | `E/coverage-test.rkt::"the reader: #N= labels, meta characters in strings, shorthands"` |
| R7 | `E/eval-test.rkt::"nil, t and truth"`; `E/lists-test.rkt::"equality"`, `"symbols"` |
| R8 | `E/honesty-test.rkt::"the reader's #RADIXr, setq of nil at run time, let-alist, thingatpt"` |
| R9 | `E/lists-test.rkt::"numbers"` |
| R10 | `E/lists-test.rkt::"hash tables"` (tests, not order) |
| R11, R12 | `E/eval-test.rkt::"dynamic and lexical binding"`, `"let, let*, setq"` |
| R13 | `E/eval-test.rkt::"defun and the function cell (Lisp-2)"`; `E/buffer-test.rkt::"interactive defuns register commands"` (redefinition) |
| R14 | `E/eval-test.rkt::"quote, progn, prog1, prog2"`, `"if, cond, when, unless, and, or, not"`, `"while, dolist, dotimes"` |
| R15 | `E/eval-test.rkt::"macros and backquote"`; `E/coverage-test.rkt::"a macro whose expansion fails signals when it runs"` |
| R16 | `E/eval-test.rkt::"runaway recursion is an Elisp error"` |
| R17 | `E/eval-test.rkt::"condition-case, signal, error, unwind-protect, ignore-errors"` |
| R18 | `E/eval-test.rkt::"catch and throw"`; `lisp/elisp-lite/main.rkt` module `test` |
| R20 | `E/honesty-test.rkt::"a circular list is an error where the manual says so, not a hang"` |
| R22 | `E/eval-test.rkt::"setf, push, pop, cl-incf"` |
| R23 | `E/eval-test.rkt::"cl-lib and subr-x macros"`; `E/coverage-test.rkt::"cl-seq keywords"` |
| R24 | `E/coverage-test.rkt::"pcase-defmacro and the seq and map patterns"` |
| R25 | `E/coverage-test.rkt::"seq.el"`, `"map.el"` |
| R26 | `E/coverage-test.rkt::"records and cl-defstruct"` |
| R27 | `E/honesty-test.rkt::"every function in the unsupported table is unbound"` (the functions) |
| R28 | `E/coverage-test.rkt::"advice"`, `tests/integration/tests/advice.rs::elisp_advice_on_a_command_it_does_not_define_goes_to_the_core` |
| R29 | `E/coverage-test.rkt::"named-let, static-if, while-let, with-memoization, if-let*"`; `E/honesty-test.rkt::"the reader's #RADIXr, setq of nil at run time, let-alist, thingatpt"` |
| R30 | `E/honesty-test.rkt::"byte-compile returns a function, as there is no byte code"`, `"hashes, cyclic aliases, function kinds"` |
| R32 | `E/builtin-features-test.rkt::"builtin-features.txt lists what elisp-lite provides"` |
| R33 | `E/eval-test.rkt::"require, provide, featurep, eval-when-compile"` (found and provided cases) |
| R35 | `E/honesty-test.rkt::"with-eval-after-load runs when the feature is provided, or at once"`, `"eval-after-load on a file name runs at the end of loading it, then after-load-functions"` |
| R36 | `E/honesty-test.rkt::"add-hook orders by depth; a new function goes before its equals unless depth > 0"` |
| R37 | `E/honesty-test.rkt::"a local hook holds t, which runs the global functions there"` |
| R38 | `E/honesty-test.rkt::"run-hook-with-args-until-success and -until-failure, run-hook-wrapped"` |
| R38a | `tests/integration/tests/hooks_services.rs::elisps_add_hook_of_a_hook_the_core_runs_goes_to_the_core`, `::a_native_packages_hook_is_heard_from_the_control_lisp_and_elisp` |
| R39, R40 | `E/honesty-test.rkt::"define-derived-mode: the parent's body and hook, keymap, syntax and abbrev tables"` |
| R41 | `E/honesty-test.rkt::"define-minor-mode: ARG from Lisp, hooks, lighter, keymap, buffer-local or global"` |
| R42 | `E/honesty-test.rkt::"define-globalized-minor-mode turns the mode on in buffers and in new major modes"` |
| R43 | `E/honesty-test.rkt::"faces and customization metadata are recorded"`, `"font-lock keywords are kept; the fontifying commands are unbound"` |
| R44 | `E/buffer-test.rkt::"positions are 1-based in Elisp and 0-based in api.rkt"`, `"motion"`, `"reading text"` |
| R45 | `E/buffer-test.rkt::"with no buffer of edom's, the current buffer is *scratch*"` |
| R46 | `E/buffer-test.rkt::"with-temp-buffer"` (in memory; `kill-buffer` restriction unchecked) |
| R47 | `E/buffer-test.rkt::"editing"` |
| R49 | `E/buffer-test.rkt::"searching"` |
| R50 | `E/buffer-test.rkt::"save-excursion restores point and follows edits"`; `E/package-test.rkt::"a command edits through the buffer API, and an option changes what it does"` |
| R52 | `E/honesty-test.rkt::"a local hook holds t, which runs the global functions there"` (local values per buffer) |
| R53 | `E/honesty-test.rkt::"buffer modification: ticks, the flag, change hooks, read-only"` |
| R54 | `E/strings-test.rkt::"text properties on strings"`; `E/buffer-test.rkt::"with-temp-buffer"` |
| R55 | `E/honesty-test.rkt::"an unsupported function is unbound and its void-function message says why"` (the signal) |
| R56 | `E/honesty-test.rkt::"each buffer has its own syntax table"` |
| R58 | `E/strings-test.rkt::"regexp translation: grouping, alternation, repetition"`, `"regexp translation: context-dependent specials"`, `"regexp translation: anchors and boundaries"`, `"regexp translation: classes"`, `"case folding"`, `"invalid regexps"`, `"string-match and match data"` |
| R59 | `E/buffer-test.rkt::"interactive defuns register commands"` |
| R60 (`p`, `P`) | `E/buffer-test.rkt::"commands take the prefix argument and args from the invoke context"` |
| R61 | `E/buffer-test.rkt::"commands take the prefix argument and args from the invoke context"` |
| R62 | `E/buffer-test.rkt::"prefix-numeric-value"` |
| R63 | `E/honesty-test.rkt::"called-interactively-p is true in the command called interactively, not below it"` |
| R64 | `E/buffer-test.rkt::"key bindings go to bind-key! on the global layer"`, `"key descriptions convert to protocol syntax"` |
| R65 | `E/honesty-test.rkt::"every function in the unsupported table is unbound"` |
| R66, R68 | `E/honesty-test.rkt::"an unsupported function is unbound and its void-function message says why"` |
| R67 (conditions, `narrow-to-region`) | `E/honesty-test.rkt::"an unsupported function is unbound and its void-function message says why"` |
| R70 | `E/package-test.rkt::"the guard holds a package's commands to its own directory"`; `RT/package-test.rkt::"an Elisp file given with --package loads through elisp-lite under the same guard"` |
| R71 | `E/package-test.rkt::"require looks only in the package's own directory"` |
| R73, R74 | `E/package-test.rkt::"a library that needs what tier 1 lacks is refused with the list, and taken back"` |
| R75 | `E/package-test.rkt::"a library that needs what tier 1 lacks is refused with the list, and taken back"` (rollback, message line) |
| R76 | `E/package-test.rkt::"a library's interactive functions become commands with inferred effect classes"`, `"#:effects overrides an inferred class"` |
| R77 | `E/package-test.rkt::"a library declares itself a package, with its header, before its commands"`, `"a library's version and the packages it requires come from its header"` |
| R78 | `E/package-test.rkt::"a library's interactive functions become commands with inferred effect classes"` (options listed), `"a command edits through the buffer API, and an option changes what it does"` |
| R80, R81 | `RT/package-test.rkt::"a guarded Elisp package may not redefine the owner's functions, and its own run guarded"`; `RT/elisp-guard-test.rkt::"a guarded package redefines neither another's functions nor the owner's"` |
| R82, R87 (`trusted-content`) | `RT/elisp-lambda-guard-test.rkt::"names that take secrets and the trust in content are the owner's"` |
| R84 | `RT/elisp-guard-test.rkt::"a builtin macro's pair is a copy: setcdr on it changes nothing"` |
| R85 | `RT/elisp-guard-test.rkt::"symbol-function of the owner's function is a copy for a guarded package"`, `"interactive-form is a copy: call-interactively evaluates the function's own"` |
| R86 | `RT/elisp-guard-test.rkt::"a guarded package may not put code-making properties on the owner's functions"` |
| R87 | `RT/elisp-guard-test.rkt::"the load path, the features and the environment are the owner's"` |
| R88 | `RT/elisp-guard-test.rkt::"guarded code sees the environment without its secrets"` |
| R89 | `RT/elisp-guard-test.rkt::"a file in a guarded package's directory loads as the package, whoever loads it"` |
| R90 | `RT/elisp-guard-test.rkt::"a guarded package's macro expands into its own code in the owner's"` |
| R91 | `RT/elisp-lambda-guard-test.rkt::"the owner's own quoted lambda in a hook still runs as the owner"`, `"a guarded package's lambda list in a hook runs as the package"`, `"after-change-functions: the package's lambda runs guarded when the owner edits"`, `"a mode hook: the package's lambda runs guarded when the owner turns the mode on"`, `"a lambda list in a variable, a list, a property or a return value runs guarded"`, `"a lambda list of the owner's that a guarded package edits runs as the package"` |
| R92 | `RT/elisp-lambda-guard-test.rkt::"an owner's function a guarded package adds to a hook runs as the package"`, `"after-load-functions and eval-after-load: the package's code runs guarded"` |
| R6, R100 | `E/honesty-test.rkt::"\\N{U+X} is read; a character name is a read error"` |
| R8, R98 | `E/honesty-test.rkt::"a defconst variable may be set, as the manual allows; nil, t and keywords may not"` |
| R40, R97 | `E/honesty-test.rkt::"derived-mode-p takes the modes as arguments or as one list"` |
| R51 (`mark-active` per buffer) | `E/honesty-test.rkt::"mark-active is buffer-local: each buffer's mark is active or not"` |
| R63, R102 | `E/honesty-test.rkt::"called-interactively-p is nil in a plain function the command calls, as in Emacs"` |
| R94, R99 | `E/out-of-scope-test.rkt::"every out-of-scope test has a one-line reason"` |
| R96 | `RT/elisp-dynamic-test.rkt::"a guarded package's code sees the owner's dynamic binding, and the owner its"`, `"a binding made on a guarded package's thread is undone when it signals or throws"` |
| R101 | `core/src/lisp_text.rs::tests::a_regexp_means_in_a_core_buffer_what_it_means_in_a_string`; `core/src/evil/align.rs::tests::emacs_regular_expressions_are_translated` |
| R103 | `RT/elisp-dynamic-test.rkt::"elisp-lite's match data is one, as Emacs's: a package's match is the caller's"` |
| R94, R95 | `E/suite-test.rkt::"s.el suite does not regress"`, `"dash.el suite does not regress"`, `"SUITE suite does not regress"` for each floor (skipped without `third_party/`) |
| R105 | `E/eval-test.rkt::"runaway recursion is an Elisp error"`, `E/eval-test.rkt::"a break or a kill deep in Elisp leaves the nesting counter as it was"`, `lisp/runtime/tests/package-test.rkt::"a guarded Elisp package may not lift the nesting bound or move the owner's places"` (the owner-only refusal, a bound below 1500, a value that is no number) |
| R106 | untested (the budgets) |
| R107 | `E/honesty-test.rkt::"hashes, cyclic aliases, function kinds"` |
| R108 | untested (a break through `condition-case`) |
| R109 | `E/honesty-test.rkt::"every function in the unsupported table is unbound"` (the process functions); `setenv` from guarded code unchecked |
| R110 | `lisp/runtime/tests/package-test.rkt::"a guarded Elisp package may not lift the nesting bound or move the owner's places"` |
| R111 | a statement of a limit; untested |
| R112 | a statement of mechanism; untested |
| R113 | untested (no test enumerates the primitives against it) |
| R114 | a statement of where the guard is specified; untested |

**Rules no test checks yet:** R19, R21, R31, R34, R48, R51 (beyond `mark-active`), R57, R60 (the
`edom-unsupported` signal for input codes at call time, and `d`, `r`, `m`, `i`), R67
(`transpose-lines` 0, `cl-loop` `being`, `secure-hash`), R69, R72, R79 (properties beyond
the options list), R83, R93, R104 (as a list; its parts are their own rules' tests); and
the parts named "unchecked" above: R10's order, R23's
`being` signal, R27's `require 'eieio`, R33's error messages, R46's `kill-buffer`
restriction, R52's swap at command start, R78's type mapping beyond `string`. The
corpus floors (R95) run only where `third_party/` has been fetched; CI without it skips
them.
Of the rules added on 2026-11-21: R106, R108, R111, R112 untested; R109 in part (5 of 8).
Of the second pass's: R113, R114 untested.
Of the third pass's (2026-11-22): R115 to R118 untested.

| Rule | Test |
|---|---|
| R115 | `lisp/runtime/tests/elisp-guard-test.rkt::"a guarded package redefines neither another's functions nor the owner's"` (the owner's declaration that allows it is not built) |
| R116 | `lisp/runtime/tests/elisp-guard-test.rkt::"a feature a guarded package provides under another's name satisfies nobody else"` (a declared dependency's feature is not told apart: a package whose name is not the feature's satisfies only itself) |
| R117 | `lisp/runtime/tests/elisp-guard-test.rkt::"a zone read through a guarded package's TZDIR is its own"` |
| R118 | `lisp/runtime/tests/elisp-guard-test.rkt::"Elisp on another thread leaves a parked catch in place"` |

Of the fourth pass's (2026-11-22): R119 untested.

| Rule | Test |
|---|---|
| R119 | `lisp-host/src/host.rs::sandbox_tests::directories_renames_and_copies_are_served_under_the_grant` (the core's side; the runtime's by reading) |

### Tests to tag

The first pass's "None" was not so: these cited tests carry no `spec:` comment for the
rules they are cited for (found in the second pass; tagging them is a code change):

- `lisp/elisp-lite/tests/eval-test.rkt::"runaway recursion is an Elisp error"`: R105
- `lisp/elisp-lite/tests/honesty-test.rkt::"every function in the unsupported table is unbound"`: R109
- `lisp/elisp-lite/tests/honesty-test.rkt::"hashes, cyclic aliases, function kinds"`: R107

## 10. Divergences

- **D9.** `\N{NAME}` in the reader is not supported (only `\N{U+X}`, R100), so GNU Emacs's
  `subr-tests.el` stops being read at `\N{HAIR SPACE}` (measurements, 2026-11-20). The
  manual documents it; no reason is given in the unsupported table, since it is syntax.
  Names need Unicode's name table (about 1 MB as text), which Racket does not have: an
  owner decision whether to ship one.
- **D11.** C-03: a pair Racket code has called `list?` on must not later be made improper
  or circular with `setcdr`; macro expanders written in Racket splice with quasiquote,
  which checks `list?`, so mutating program text as data after expansion is not covered.
  Not audited exhaustively.
- **D12.** Resolved (security round 2): `check-depth` runs at every depth and takes a
  value that is not an exact positive integer as 1600; `max-lisp-eval-depth` is owner-only.
- **D13.** Resolved (security round 2): `max-lisp-eval-depth`, `user-emacs-directory`,
  `temporary-file-directory`, `custom-file`, `auto-save-list-file-prefix`,
  `backup-directory-alist` and `auto-save-file-name-transforms` are owner-only.
- **D14.** Resolved (third round, 2026-11-22), reproduced: `at-toplevel` now restores the
  counter and the active catches in a `dynamic-wind` (a break), and an entry not already
  inside Elisp (`elisp-running`) starts from no depth and no catches (a thread killed
  outright, which runs no unwind). As found: (second pass) R105: the nesting counter is not left as found when a break ends
  Elisp code. `at-toplevel` (`lisp/elisp-lite/main.rkt:75-91`), the entry of `el-eval`,
  `el-call` and `el-load`, puts `eval-depth` and the active catches back only for
  `el-throw?` and `exn:fail?`, and `run-body` (`lisp/elisp-lite/compile.rkt:243-248`)
  lowers the counter with `begin0`, on a normal return only. A command cancelled with `C-g`
  (runtime.md R35), or a guarded thread killed outright (R96), at depth N therefore leaves
  `eval-depth` at N for good: each later Elisp call has `max-lisp-eval-depth` minus N levels,
  the losses add up over cancels, and once they reach the limit every Elisp call signals
  `excessive-lisp-nesting` until the runtime is restarted. The stale active catches make a
  later `throw` to such a tag fail late, as `no-catch` at the top, instead of at once.
- **D15.** Resolved (SEC-0152): `may-set-function?` allows a guarded package an empty cell or its own; another package's is refused with `P may not redefine F, which Q defined`. As found: (Third pass, 2026-11-22.) R115: `may-set-function?`
  (`lisp/elisp-lite/core.rkt:567-569`) lets guarded code set any cell whose `fowner` is set,
  that is, any cell another guarded package defined; `set-function!` (`:583-597`) then
  makes it the caller's. R81 asked for this; the rule is new.
- **D16.** Resolved (SEC-0152): `provide` records the principal (`feature-providers`); `require` takes a feature as provided only when the owner's code, the requiring principal itself, or the principal whose package or main file is named so provided it, and otherwise loads the library, whose `provide` (as the owner, or as the named package) takes the feature over. As found: (Third pass.) R116: `provide` (`lisp/elisp-lite/data.rkt:465-471`) adds to the one
  `features` list with no record of who provided it, and `require` (`:615-617`) answers at
  once for any feature on it, whoever provided it. R87 lets guarded code `provide` ("`provide`
  still adds features").
- **D17.** Resolved (SEC-0152): the zone cache is keyed by `(TZDIR . name)`, the caller's `TZDIR`, and holds at most 1,024 zones. As found: (Third pass.) R117: `named-zone` (`lisp/elisp-lite/time.rkt:147-151`) caches each
  name's zone in one `zone-cache` for every principal, unbounded, and `tzif-zone`
  (`:210-216`) reads the caller's `TZDIR` first. A guarded package that sets `TZDIR` in its
  own environment (R88 passes `TZDIR`; its `setenv` changes only its copy) to its directory
  holding a crafted `Europe/Berlin` and formats one time fixes that zone for the owner's
  `format-time-string`, `decode-time` and `encode-time` until the runtime restarts: wrong
  times in the owner's buffers and files, no code run.
- **D18.** Resolved (SEC-0152): the nesting depth and the active catches are thread cells (preserved: a thread starts with its creator's, so a guarded call's thread throws to its caller's catches); an entry on another thread changes only its own. A call costs about 13 ns more (fib 22, 57,000 calls: 3.17 to 3.94 ms, 2026-11-22). As found: (Third pass.) R118: `eval-depth` (`lisp/elisp-lite/compile.rkt:230-232`) and
  `active-catches` (`lisp/elisp-lite/core.rkt:108-110`) are module-level variables shared by
  every thread, and `at-toplevel` (`lisp/elisp-lite/main.rkt:83-104`) sets both to empty at
  an outermost entry and back to empty when it ends. An Elisp entry that runs while other
  Elisp code is parked therefore leaves that code's catches gone: its `throw` signals
  `no-catch` (`lisp/elisp-lite/data.rkt:404-407`). Elisp's own prompts are unsupported, so
  the parked case needs Elisp waiting on a nested command that prompts; not reproduced.

Fourth pass (2026-11-22). Checked against the code: D15 (`may-set-function?`,
`lisp/elisp-lite/core.rkt:571-574`), D16 (`feature-providers` and `feature-satisfies?`,
`lisp/elisp-lite/data.rkt:467-499`) hold, and the cited tests of R115 to R118 exist. D17 and
D18 were not re-read. None reopened.

- **D19 (R119).** Resolved in part (round 5, 2026-11-22): `make-directory` (with parents), `delete-directory` (not recursive), `rename-file` and `copy-file` send `file` with `op` `make-directory`, `delete-directory`, `rename` and `copy` (`data` `0:PATH` or `1:PATH`, whether what is there may be replaced), and the core checks both ends against the grant. `make-empty-file`, `copy-directory`, `make-symbolic-link`, `set-file-modes`, `set-file-times`, `make-temp-file` and a recursive `delete-directory` are as found. As found: Only five functions call `brokered` (`lisp/elisp-lite/files.rkt:49-54`;
  used at `:368`, `:450`, `:517`, `:563-574`). `make-directory` (`:411`), `delete-directory`
  (`:417`), `make-empty-file` (`:424`), `rename-file` (`:452`), `copy-file` (`:457`),
  `copy-directory` (`:464`), `make-symbolic-link` (`:479`), `set-file-modes` (`:276`),
  `set-file-times` (`:486`) and `make-temp-file` (`:499`) raise `file-error` with the
  system's "Operation not permitted" in the sandbox on a granted directory. A package that
  makes a subdirectory of its granted notes directory before writing to it fails there.
  Found by reading.
