# elisp-lite

An Emacs Lisp implementation in Racket. It targets the language described in the Emacs Lisp
Reference Manual, not GNU Emacs internals, and has no dependency on GNU Emacs. It loads s.el,
dash.el, f.el, ht.el, string-inflection and move-text unmodified and passes all or nearly all
of their own test suites, and is measured against a wider corpus (compat, ts, xr, yaml,
cond-let, llama and GNU Emacs's own suites for seq, map, pcase, subr-x, cl-lib and gv; 79%
of its 574 tests pass) and GNU Emacs 30.1's gate suites for the primitives and preloaded
libraries (14% of 1,104 so far; `docs/design/measurements.md`). Libraries like these load
as edom packages ("tier 1", `docs/design/decisions/elisp-lite.md` C-14 to C-21). It aims
to be a superset of the manual's interface (C-22); what it leaves out is unbound and says
why (C-23).

## Using it

As a `#lang`:

```racket
#lang elisp-lite
(defun shout-word ()
  "Upcase the word after point."
  (interactive)
  (upcase-word 1))
(global-set-key (kbd "C-c !") 'shout-word)
```

The module body is Elisp. It is evaluated form by form when the module is instantiated. The module
exports `elisp-lite-reload!`, a thunk that evaluates the body again (for example to re-register
its commands).

From Racket (`elisp-lite/main`):

```racket
(require elisp-lite/main)
(el-eval-string "(mapcar #'1+ '(1 2 3))")   ; => '(2 3 4)
(el-eval '(+ 1 2))                          ; one form as data
(el-load "third_party/s/s.el")              ; load a file
(el-call 's-snake-case "fooBar")            ; => "foo_bar"
(el-function 's-trim)                       ; => a Racket procedure, or #f
(el->string v)                              ; printed representation (prin1)
```

Elisp errors reach Racket as `el-signal` exceptions (a subtype of `exn:fail`) carrying the error
symbol and data, e.g. `(void-function foo)`, `(wrong-type-argument listp 1)`,
`(args-out-of-range [1 2] 5)`.

## Value mapping

Elisp values are ordinary Racket values. Nothing is converted at the boundary.

| Elisp | Racket |
|-------|--------|
| `nil`, `()` | `'()`. Racket's `#f` also counts as false in Elisp conditionals. |
| `t` | the symbol `t` |
| symbol | symbol. A keyword `:k` is the symbol named `":k"`, not a Racket keyword. `make-symbol` gives an uninterned symbol. |
| integer | exact integer (fixnums and bignums) |
| float | flonum |
| character | exact integer (the code point, plus Emacs modifier bits for key events) |
| string | Racket string, mutable when produced by the reader or a string function. Text properties are kept in a weak side table keyed by the string. |
| cons, list | Racket pair. `setcar`/`setcdr` mutate it in place. |
| vector | mutable Racket vector |
| hash table | mutable Racket hash (`eq`, `eql` or `equal`) |
| function | Racket procedure. A symbol with a function cell and a `(lambda ...)` list are also callable. |
| macro | `(macro . procedure)` in a symbol's function cell |
| buffer | a `buffer-backend` from `lisp/runtime/api.rkt` |
| key sequence | vector of events as returned by `kbd` |

`equal` is Racket's `equal?`, `eql` is `eqv?`, `eq` is `eq?`. Each symbol has a cell with separate
value and function slots (Lisp-2), a property list and a "special" flag.

## What is supported

- **Reader**: integers, floats, `?a` characters with escapes (`?\n`, `?\C-a`, `?\M-x`, `?\x41`,
  `?é`), strings with Elisp escapes, symbols with Elisp's character set, `'`, `` ` ``, `,`,
  `,@`, `#'`, vectors, dotted pairs, comments, `#x`/`#o`/`#b`, `#:sym`, `#s(hash-table ...)`.
- **Evaluation**: lexical binding everywhere, with `defvar`/`defconst`/`defcustom` variables bound
  dynamically by `let`, `let*` and lambda lists. `lambda`, `defun`, `defmacro`, `defsubst`,
  `&optional`, `&rest`, `setq`, `progn`/`prog1`/`prog2`, `if`/`cond`/`when`/`unless`/`and`/`or`,
  `while`/`dolist`/`dotimes`, `catch`/`throw`, `condition-case` (including `:success`), `signal`,
  `error`, `unwind-protect`, `ignore-errors`, `define-error`, `declare`, `interactive`,
  `require`/`provide`/`featurep`/`load`, `eval`, `macroexpand`, `macroexpand-all`, backquote
  (nested too), `function`, `funcall`, `apply`, `fset`, `defalias`, `symbol-function`.
- **Places**: `setf`, `push`, `pop`, `cl-incf`/`cl-decf`, `cl-pushnew`, `cl-callf`, `cl-letf` on
  variables, `car`/`cdr` family, `nth`, `elt`, `aref`, `gethash`, `get`, `plist-get`,
  `alist-get`, `symbol-value`, `symbol-function`; `gv-define-setter`, `gv-define-simple-setter`,
  `defsetf`.
- **cl-lib / subr-x / pcase**: `cl-loop` (the common clauses, see `cl.rkt`), `cl-case`,
  `cl-flet`, `cl-labels`, `cl-macrolet`, `cl-destructuring-bind`, `cl-defun` with `&key`,
  `cl-block`/`cl-return`, the usual `cl-` sequence functions with `:test`/`:key`, `pcase` (with
  backquote, `pred`, `guard`, `and`, `or`, `app`), `pcase-let`, `pcase-dolist`, `if-let`,
  `when-let`, `thread-first`/`thread-last`, a subset of `seq-`, `rx`.
- **Data**: lists, alists, plists, vectors, strings, symbols, hash tables, numbers (integer
  division truncates, bignums, floats), `sort`, `format` (`%s %S %d %o %x %X %c %e %f %g`, flags,
  width, precision, field numbers), `message`, `prin1`/`princ`, `read`.
- **Strings and regexps**: Emacs regexp syntax is translated to Racket regexps (`regexp.rkt`):
  `\(` `\)` `\|` `\{m,n\}`, `\(?:`, back references, `\w` `\W` `\s-` `\sw` `\S-`, `[[:alpha:]]`
  and the other named classes (Unicode-aware), `` \` `` `\'` `^` `$` with Emacs's context rules,
  `\b` `\B` `\<` `\>` `\_<` `\_>`, non-greedy operators, `case-fold-search`. `string-match`,
  `string-match-p`, `match-string`, `match-beginning`/`-end`, `match-data`, `set-match-data`,
  `save-match-data`, `replace-match`, `replace-regexp-in-string`, `regexp-quote`, `regexp-opt`,
  `split-string`, `string-trim`, text properties on strings (`propertize`,
  `equal-including-properties`, ...).
- **Buffers** (through `lisp/runtime/api.rkt`, converting 1-based Elisp positions to 0-based):
  `point`, `point-min`, `point-max`, `goto-char`, `forward-char`, `backward-char`,
  `forward-word`, `backward-word`, `forward-line`, `beginning-of-line`, `end-of-line`,
  `line-beginning-position`, `line-end-position`, `skip-chars-forward`/`-backward`, `insert`,
  `delete-region`, `delete-char`, `erase-buffer`, `buffer-substring`(`-no-properties`),
  `buffer-string`, `char-after`, `char-before`, `bobp`, `eobp`, `bolp`, `eolp`,
  `save-excursion`, `re-search-forward`/`-backward`, `search-forward`/`-backward`, `looking-at`,
  `replace-match`, `count-matches`, `upcase-region` and friends, `fill-region` (simple), and
  `with-temp-buffer` (an in-memory buffer that also keeps text properties).
- **Commands and keys**: a `defun` with an `interactive` form calls `register-command!` with its
  name, effect class, docstring, source file and line. The effect class is `reversible` unless
  declared: `(declare (edom-effect pure))`. `global-set-key`, `keymap-global-set` and
  `(define-key global-map ...)` call `bind-key!` on layer `"global"`, converting Emacs key
  descriptions (`C-c s`, `<f5>`, `C-<left>`, `[(control c) ?s]`, `"\C-cs"`) to protocol syntax.
- **The core's commands, buffers and elements** (protocol version 3), for a command that runs
  against a core: `(edom-run-command COMMAND &rest ARGS)` runs any command by name through
  the core, `edom-create-buffer`, `edom-buffer-list`, `edom-switch-to-buffer` and
  `edom-kill-buffer` work on the core's buffers by id or name, and `edom-elements-by-role` and
  `edom-elements-by-tag` list the elements of the buffer's page. They carry the `edom-`
  prefix because `switch-to-buffer`, `buffer-list` and the rest are documented Elisp functions
  on buffer objects, which these are not (`docs/design/decisions/protocol-3.md`, P3-0010).
- **ERT**: `ert-deftest` (with `:expected-result` and `:tags`), `should`, `should-not`,
  `should-error`, `skip-unless`; ert-x's temporary files and directories and message capture.
- **Coverage additions** (2026-11-19, decisions 0105 to 0114; Elisp sources in `lib/`):
  records and `cl-defstruct`; `pcase-defmacro` and the `seq`, `map` and `cl-struct`
  patterns; all of seq.el; map.el; cl-seq's keyword arguments, `cl-mismatch`, `cl-search`,
  `cl-substitute`, `cl-symbol-macrolet`, `cl-deftype`; advice (`advice-add`,
  `define-advice`, `add-function`); `named-let` as a loop; time (`time.rkt`: timestamps,
  `decode-time`/`encode-time`, `format-time-string`, parsing, POSIX and system-database
  zones); keymaps as data; completion tables; symbol shorthands and `#N=` in the reader;
  file-name, string, ring and environment functions. What each library of the corpus
  still lacks is in `docs/notes/porting.md`.
- **Tier 1 additions** (`editing.rkt`, `files.rkt`): buffers by name, markers, the mark and the
  region, the kill ring, columns, `transpose-lines`, buffer-local variables, syntax tables
  (classes only), files and directories, unibyte strings and coding systems, versions,
  `define-inline`, `autoload`, `defcustom` as a user option. The full list is C-14.
- **Round 1 of C-22** (2026-11-20, C-23; `lib/hooks.el`, `lib/modes.el`, `lib/simple.el`,
  `unsupported.rkt`): hooks with LOCAL, DEPTH and `t`; `after-load-alist`,
  `with-eval-after-load` and `load-history`; derived and minor modes with their keymaps,
  syntax and abbrev tables and hooks; `kill-all-local-variables`; buffer modification
  ticks, change hooks and `buffer-read-only`; one syntax table and local keymap per
  buffer; `*scratch*` as the current buffer when there is no other; obarrays; hashes;
  progress reporters; `buffer-match-p`. What edom leaves out is unbound, and its
  `void-function` message names the reason; a supported function used in an unsupported
  way signals `edom-unsupported`.

## Elisp libraries as packages

An unmodified library loads as a guarded edom package: files only in its own directory, no
network, no programs; its interactive functions become commands (`package.rkt`, C-15). The
guard runs in the same process as edom's own Lisp and is not a sandbox
(`docs/guide/07-trust.md`).
From your configuration (`#lang control`):

```racket
(elisp-package "elisp/dash.el")                 ; dependencies first
(elisp-package "elisp/string-inflection.el")
(setopt string-inflection-skip-backward-when-done #t) ; its options are settings, by their names
(define-keys global-map "C-c C-u" string-inflection-all-cycle)
(leader "x i" string-inflection-all-cycle "inflect")
```

A relative path is relative to the configuration file. `#:effects '((cmd . reversible))`
overrides an inferred effect class, `#:allow '(fn ...)` accepts named missing functions,
`#:strict? #t` refuses the whole library if anything is missing. A host can also load one
with `--package lib.el`. From Racket, `(elisp-package-load path)` returns an `elisp-package`
with its features, commands and their effect classes, refused commands with what they lack,
missing functions and user options.

After loading, the library is read (`analyze.rkt`): a command that can reach a function
elisp-lite lacks, or whose `interactive` spec needs a prompt, is not registered and is
listed (C-16). Effect classes are inferred from the primitives a command can reach (C-18).
`tools/bench-packages.rkt` measures load time, memory and the cost of a call.

## Running the third-party suites

```
nix develop -c scripts/fetch-elisp.sh
nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt s
nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt --quiet dash
```

The other suites are in `suite.rkt`'s table: the tier 1 libraries, the coverage corpus, GNU
Emacs 30.1's gate suites (`buffer`, `editfns`, ..., `eieio`) and the load-only packages;
`all` runs every one.

Each test runs in isolation with a time limit (`--timeout SECONDS`, default 10). The runner prints
one line per test (`--quiet` prints only failures), any top-level forms of the suite that failed
to load, and a summary line with totals. It exits 0 unless the harness itself breaks. Tests that
fail because of a GNU Emacs implementation quirk are listed in `out-of-scope.rkt` with a reason;
it lists 29 (ts 2, llama 20, pcase 3, cl-lib 3, gv 1). The summary's out-of-scope count also
takes in tests skipped as `:expensive-test`, which Emacs's own test run leaves out.

`tests/suite-test.rkt` asserts that the pass counts do not fall below the level reached. It is
skipped, with a message, when `third_party/` is absent.

## How it works

- `read.rkt` reads Elisp text into data and records the source line of every list.
- `compile.rkt` compiles a form into a Racket closure. Lexical variables are resolved at compile
  time to a slot in a chain of frame vectors; global and special variables go through symbol cells
  captured by the closure. Macros are expanded at compile time; a call compiled before its macro
  was defined is expanded on first use.
- Dynamic binding is shallow: `let` on a special variable saves the cell's value, sets it and
  restores it on any exit (`dynamic-wind`).
- Errors are Racket exceptions (`el-signal`); `throw` is a raised `el-throw` value. Exceptions
  raised by Racket primitives are mapped to Elisp conditions.
- `macros.rkt`, `cl.rkt`, `rx.rkt` hold macros written in Racket; `prelude.el` holds macros
  written in Elisp. `data.rkt`, `lists.rkt`, `strings.rkt`, `buffer.rkt` hold primitives.
  `ert.rkt` is the test framework and `suite.rkt` loads and runs the third-party suites.

## Known gaps

- Every file is treated as `lexical-binding: t`. Dynamic binding is per symbol (`defvar`), not per
  file.
- No bytecode, native compilation, display, windows, frames, processes, overlays, timers,
  narrowing, fontification, EIEIO, generic functions, generators or threads. (`cl-defstruct`
  and advice are there, decisions 0108 and 0109.) `(edom-unsupported-reason 'FN)` says
  why, and in which round of C-22 it comes, if it does.
- Modes, their keymaps and faces are Elisp data: the core's modes and keys do not see them
  yet. Change hooks run for Elisp's edits, not for typing into an edom buffer.
  `called-interactively-p` is true in a command's body when it was called interactively,
  and, as in Emacs, not in the functions that body calls (C-24).
- Markers follow edits made through elisp-lite only; held across commands in an edom buffer
  they do not see your typing. The mark, region and kill ring are elisp-lite's own,
  not edom's selection and clipboard (C-19).
- Buffer-local values are swapped in when elisp-lite switches buffers and when a command
  starts; a `let` of a buffer-local variable around a buffer switch is not supported.
- Syntax tables hold syntax classes only (no flags, parentheses or comments). Without one, a word character is a Unicode letter, mark
  or digit. `\c` categories and `\=` are not supported.
- Explicitly numbered groups `\(?N:...\)` are treated as ordinary groups.
- Hash tables iterate in Racket's order, not insertion order.
- `kbd` always returns a vector of events (Emacs returns a string when it can). Only the global
  keymap reaches the core; other keymaps are plain data.
- Buffer text properties exist only in temporary buffers. Regexp searches in a buffer fetch the
  whole buffer text for each call.
- `format` does not carry text properties into its result. `upcase` and friends map character by
  character (no special casing such as `ß` to `SS`).
- `interactive` supports no-argument forms, list forms, and the codes `p`, `P`, `d`, `r`, `m`
  and `i`. Codes that read input need the invoke to carry the arguments.
- While a command runs from an `invoke`, `current-prefix-arg` is the invoke's prefix argument:
  an integer or nil. The core sends a number, so `C-u` alone is 4 rather than `(4)` and `-`
  alone is -1 rather than the symbol `-`; `(interactive "P")` therefore yields an integer or
  nil. `prefix-numeric-value` accepts all the Emacs forms. An invoke's `args`, if any, become
  the function's arguments instead of the `interactive` form's.
- Printing circular structure signals an error rather than using `#N=` labels.
- A pair on which Racket code has called `list?` should not later be turned into an improper or
  circular list with `setcdr`; see `docs/design/decisions/elisp-lite.md`.
