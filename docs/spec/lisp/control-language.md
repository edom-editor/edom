# The control Lisp: the language

## 1. Scope

This file specifies `#lang control` as a language: how its text is read, which names a
module sees and which of them are Racket's or replaced, what is true and false, how
definitions and docstrings are written, how errors are raised and caught, how numbers
divide and round, and exactly what `format`, `message`, `error` and `user-error` print.

It does not specify:

- the library functions one by one (buffers, search, lines, properties, files, timers,
  hash tables, sequences, prompts, keys, settings, hooks, modes, advice, packages): see
  [control-library.md](control-library.md). This file gives only the syntax of the defining
  forms (`define-command`, `define`) and the rules every function shares (truth, positions);
- the runtime process that loads modules, runs commands and enforces budgets and the guard:
  see [runtime.md](runtime.md);
- elisp-lite, the other front end: see [elisp-lite.md](elisp-lite.md);
- `define-package` and `use-package`: see [../packages-system/packages.md](../packages-system/packages.md);
- the wire: [`docs/reference/protocol.md`](../../reference/protocol.md) (version 19).

The implementation is `lisp/control/main.rkt` (the module language), `lisp/control/format.rkt`
(`format`), `lisp/control/library.rkt` (arithmetic), `lisp/control/lang/reader.rkt` (the
reader) and `lisp/runtime/error.rkt` (error kinds). The user's reference is
[`docs/reference/lisp-api.md`](../../reference/lisp-api.md); the decisions are 0035, 0040,
0059, 0130 to 0139 in `docs/design/decisions.md` and D-06, D-10 in
`docs/design/decisions/control-lisp.md`.

## 2. Terms

- **Control module**: a file whose first line is `#lang control`, loaded by the runtime (an
  init file, a `--package` file, a file one of them requires).
- **Evaluated text**: forms handed to `control-eval` by `eval-region`, `eval-buffer`,
  `eval-last-sexp` (`C-x C-e`) or `eval-expression` (`M-:`), evaluated at the top level of one
  namespace that lives as long as the runtime (`lisp/init/eval.rkt`).
- **False**: the values `#f` and `'()`. **True**: every other value. `nil` is a variable whose
  value is `'()`; `t` is a variable whose value is `#t`.
- **The surface**: the set of identifiers `lisp/control/main.rkt` provides. A control module
  sees exactly the surface plus what it defines.
- **Racket's** (of a name): the surface binds the name to the binding of the same name in
  `racket/base`, `racket/list`, `racket/string` or `racket/match`, unchanged.
- **Replaced** (of a name): the surface binds a name Racket also has to edom's own binding
  with Emacs's meaning.
- **Command value**: what `define-command` binds its name to: a procedure (calling it runs the
  body with the given arguments) that prints as `#<command NAME>`.
- **Mode name**: an identifier with no binding where it is written whose name matches the
  regular expression `.-mode$`.
- **Emacs keyword**: an identifier whose name matches `^:.` (`:test`, `:around`).
- **Racket keyword**: a `#:name` token (`#:effect`); it is syntax, not a value.
- **princ form / prin1 form**: how `%s` and `%S` print a value (R50).

## 3. Interface

The language's own forms and functions. Every other name of the surface is a library
function ([control-library.md](control-library.md)).

| Name | Kind | Contract |
| --- | --- | --- |
| `#lang control` | reader | Racket's s-expression reader with module language `control` (R1). |
| `require` | syntax | `(require "FILE.rkt" ...)`: sibling files only (R9). |
| `load` | syntax | `(load "FILE.rkt" [NOERROR])`: a sibling file run when the form runs; with NOERROR a missing file is nil (R86). |
| `define` | syntax | `(define NAME EXPR ["doc"])` a variable; `(define (NAME . FORMALS) ["doc"] BODY ...)` a function (R24 to R28). |
| `define-command` | syntax | `(define-command NAME-OR-(NAME PARAM ...) [#:effect CLASS] [#:interactive SPEC] ["doc"] BODY ...+)` (R29 to R33). |
| `if` `when` `unless` `cond` `and` `or` `not` `null` `while` `filter` | syntax / functions | Replaced: take both false values as false (R12 to R19). |
| `nil`, `t` | variables | `'()` and `#t` (R11). |
| `function`, `#'` | syntax | `(function NAME)`, read from `#'NAME` (R22). |
| `error`, `user-error` | functions | `(error FORMAT ARGS ...)`: signal an error whose message is `(format FORMAT ARGS ...)` (R34, R68). |
| `condition-case` | syntax | `(condition-case VAR BODYFORM HANDLER ...)`, HANDLER `(CONDITION FORM ...)` or `((CONDITION ...) FORM ...)` (R37, R38, R69). |
| `ignore-errors`, `unwind-protect` | syntax | `(ignore-errors BODY ...)`, `(unwind-protect BODYFORM UNWIND ...)` (R70, R71). |
| `signal` | function | `(signal CONDITION DATA)` (R70). |
| `error-message-string` | function | `(error-message-string CONDITION)` → string (R41). |
| `format` | function | `(format STRING OBJECTS ...)` → string, Emacs's directives (R49 to R63). |
| `message` | function | `(message FORMAT ARGS ...)` → the text, shown; `(message nil)` clears (R64, R65). |
| `/` `%` `mod` `1+` `1-` `floor` `ceiling` `round` `truncate` `float` `random` | functions | Replaced arithmetic (R42 to R48). |

Racket's names on the surface, unchanged: `lambda` `λ` `let` `let*` `letrec` `else` `begin`
`set!` `quote` `quasiquote` `unquote` `unquote-splicing` `void` `equal?` `eq?` `+` `-` `*`
`quotient` `remainder` `modulo` `=` `<` `<=` `>` `>=` `min` `max` `abs` `add1` `sub1` `zero?`
`positive?` `negative?` `even?` `odd?` `number?` `integer?` `expt` `sqrt` `exp` `log`
`string?` `string-length` `string-ref` `substring` `string-append` `string` `string=?`
`string<?` `string-upcase` `string-downcase` `string-titlecase` `string-trim` `string-split`
`string-join` `string-prefix?` `string-suffix?` `string->number` `number->string`
`string->list` `list->string` `char?` `char=?` `char-upcase` `char-downcase`
`char-alphabetic?` `char-numeric?` `char-whitespace?` `char-upper-case?` `char-lower-case?`
`list` `cons` `car` `cdr` `first` `second` `third` `rest` `last` `null?` `pair?` `list?`
`append` `list-ref` `member` `assoc` `map` `for-each` `foldl` `apply` `match`, and the
module plumbing `#%datum` and `#%top-interaction`.

Replaced beyond the table: `#%module-begin` (R23), `#%app` and `#%top` (R20, R21), `length`,
`reverse`, `sort` (library versions over lists, vectors and strings; see
control-library.md).

## 4. Behaviour

### Reading

- **R1.** A control module's text MUST be read by Racket's default reader
  (`syntax/module-reader` with module path `control`, `lisp/control/lang/reader.rkt`), which
  resolves `control` through the collection path to `lisp/control/main.rkt`. The syntax is
  therefore Racket's: `( )`, `[ ]` and `{ }` as parentheses; `'X` `` `X `` `,X` `,@X`;
  `#'X`, read as `(syntax X)`; `#t` `#f` `#true` `#false`; characters `#\a`; strings with
  Racket's escapes; Racket keywords `#:name`; numbers in Racket's syntax (integers of any
  size, `1/2` exact rationals, `1.5`, `1e3`, `#x1F`); vectors `#(...)`; dotted pairs; comments
  `;`, `#| |#` and `#;`. Symbols are case-sensitive. Emacs's `?a` character syntax does not
  exist: `?a` is a symbol.
- **R2.** Evaluated text MUST be read with the same reader, with `read-accept-reader` and
  `read-accept-lang` off, so `#reader` is refused. A first line `#lang control` MUST be
  blanked (replaced by spaces, keeping positions and lines); a first line `#lang` naming any
  other language MUST fail with `eval: #lang LANG: only the control Lisp (#lang control) is
  evaluated`. Text with no forms MUST fail with `nothing to evaluate`.
- **R3.** A read error in evaluated text MUST evaluate none of the text's forms.

### The surface

- **R4.** A control module MUST see only the surface and its own definitions. In particular
  `provide`, `define-syntax`, `module`, `eval`, `dynamic-require`, `system`, file ports,
  `call/cc`, `vector-ref`, `with-handlers`, `raise` and `dynamic-wind` are unbound. An
  unbound name in call position that is not a mode name MUST call the export registry's
  function of that name when the call runs (decision 0184), and fail then with `NAME:
  unbound identifier; undefined here and no function of the registry` when there is none;
  any other use of an unbound name that is not a mode name or an Emacs keyword MUST be an
  expansion-time syntax error (`unbound identifier`) in a module.
- **R5.** A control module MUST NOT define macros: no `define-syntax`, `syntax-rules` or
  `define-macro` is on the surface.
- **R6.** Names that the language once had and replaced (`bind-key`, `unbind-key`,
  `label-key`, `leader-unbind`, `set-theme`, `set-font`, `set-direnv`, `package-set`,
  `elisp-setopt`, `add-hook!`, `process-send`, `process-close-input`, `process-kill`,
  `buffer-set-position!`, `node-info`, `hash-ref`, `layer-name`, `buffer-text-property`) MUST
  be plain unbound identifiers (decision 0137: no tombstones).
- **R7.** A module's top-level expression values MUST NOT be printed (the body is a
  `#%plain-module-begin`).
- **R8.** A Racket keyword MUST be accepted only where a form or function declares it
  (`#:effect`, `#:prefix-arg`, `#:category`); a keyword a procedure does not take MUST fail
  with Racket's application error. Emacs's own keyword arguments are written as Emacs keywords
  (`:test`), positionally (decision 0137).

### Modules and requires

- **R9.** `(require FILE ...)` MUST take only string literals that do not start with `/`,
  have no path segment `..`, and end in `.rkt`; anything else (a collection path, `(file ...)`,
  an absolute path, `../x.rkt`, `x.txt`) MUST be a syntax error `require takes sibling .rkt
  files, such as "keys.rkt"`. An accepted `require` is Racket's `require` of that relative
  path.
- **R10.** Because a control module has no `provide`, requiring a file MUST import none of
  its definitions: the required file runs for its effects (the commands, keys, settings and
  hooks it registers), which other files then name by symbol or string.
- **R86.** `(load FILE [NOERROR])` MUST take FILE as R9 does (a string not starting with
  `/`, with no segment `..`, ending in `.rkt`; else an argument error naming "a sibling .rkt
  file"), resolved against the directory of the file the form is written in, and run it
  when the form is evaluated, as a `require` of it would (R10, R82: through the code's
  guard; from the owner's directory only a file the host checked). It MUST answer `t`. With
  NOERROR non-nil and no such file it MUST run nothing and answer `nil`; any other failure
  (the file is not checked, it fails to load, NOERROR is nil and it is missing) MUST be
  raised as it is. It is how an init file loads a file kept out of its repository
  (decision 0181).
- **R10a.** In evaluated text, a `require` by file MUST be refused unless the resolved file
  is in the owner's configuration directory (`~/.edom`), with `evaluated code requires only
  files of the owner's configuration directory (~/.edom), not PATH`; a `require` of a
  collection MUST be refused by R9's syntax check (`require: expected string`). A file already
  loaded MUST be imported as it is, not run again.

### Truth

- **R11.** `nil` MUST evaluate to `'()` and `t` to `#t`.
- **R12.** `(if C THEN ELSE ...)` MUST evaluate THEN when C is true, else the ELSE forms as a
  body, whose value is the last one's; with no ELSE forms the value MUST be `'()`.
- **R13.** `(when C BODY ...)` MUST be BODY's value when C is true, else `'()`;
  `(unless C BODY ...)` the reverse.
- **R14.** `(cond CLAUSE ...)`: a clause `[TEST BODY ...+]` runs BODY when TEST is true; a
  clause `[TEST]` gives TEST's value when true; `[TEST => F]` gives `(F TEST-value)` when true;
  `[else BODY ...]` as the last clause always runs. When no clause applies the value MUST be
  `'()`.
- **R15.** `(and)` MUST be `#t`; `(and E ...)` MUST evaluate left to right, return the first
  false value, else the last value. `(or)` MUST be `'()`; `(or E ...)` MUST return the first
  true value, else the last value.
- **R16.** `(not V)` and `(null V)` MUST be `#t` when V is false, else `#f`. `null?` is
  Racket's: `#t` only for `'()`.
- **R17.** `(while C BODY ...)` MUST repeat BODY while C is true and evaluate to `'()`.
- **R18.** `filter` and every library function that takes a predicate (`seq-filter`,
  `seq-find`, `sort`, ...) MUST take both false values as false.
- **R19.** Functions of the language MUST answer `#f` where Emacs answers nil meaning "no"
  and `'()` where Emacs answers an empty list.

### Names

- **R20.** An Emacs keyword in expression position with no binding MUST evaluate to itself,
  the symbol (`:test` is `':test`).
- **R21.** A mode name MUST be both a function and a variable (decision 0134): called with no
  argument or one, `(NAME [ARG])` runs the mode (R21a); called with two or more arguments it
  MUST fail with `NAME: a mode takes one argument`; read, it MUST be whether the mode is on in
  the current buffer (its setting, read from the core, true or false as R11 to R19). In
  evaluated text, a function or variable of that name defined by earlier text MUST be used
  instead.
- **R21a.** Running a mode with ARG: `'toggle` toggles, a real number turns it on when
  positive and off otherwise, anything else (none, `nil`, a symbol) turns it on. Inside a
  command or a hook's run the mode's command runs with argument 1 or 0; outside one (an init
  file while it loads) the mode's setting is set as `setopt` sets it, with the form's
  `FILE:LINE`. A minor mode defined in the file with `define-minor-mode` behaves the same, and
  `(set! NAME V)` on it MUST be a syntax error.
- **R22.** `(function NAME)` (and `#'NAME`) MUST be: NAME's value when NAME is bound where it
  is written; the symbol NAME when NAME is a mode defined in the file; in evaluated text, a
  top-level function of that name defined before, else the symbol NAME (a command, which need
  not exist yet). `(function EXPR)` of a non-identifier MUST be EXPR.

### Definitions and docstrings

- **R23.** Each top-level form that has a source file and a line MUST note that file and line
  before it runs (so an error is reported with its line even when Racket gives none), and the
  module body MUST forget the noted form after its last form, so code running later (a
  command, a hook) is at no form.
- **R24.** `(define NAME EXPR "doc")`, with a literal string as the third operand, MUST define
  the variable NAME as `(define NAME EXPR)` and record the string as its docstring. Any other
  `(define NAME EXPR X)` is Racket's `define` and so a syntax error.
- **R25.** A top-level `(define NAME EXPR)` or `(define NAME EXPR "doc")` in a module or in
  evaluated text MUST be recorded as a variable of the control Lisp (name, file, line, the
  package it was loaded as, a reader of its current value, the docstring or none) for
  `describe-variable`. A function definition MUST NOT be recorded as a variable.
- **R26.** A module-level `(define (NAME . FORMALS) BODY ...)` whose formals have no Racket
  keyword MUST bind NAME to an advisable procedure (`make-advisable`) with NAME's name and the
  lambda's arity, so `advice-add` on NAME runs around every call to it from anywhere. A
  definition inside a body, or with keyword formals, MUST be Racket's `define`.
- **R27.** Such a function MUST be recorded for `describe-function` with its file and line,
  its argument list written as Emacs does (`a [b] . rest` for `(a [b 1] . rest)`: an optional
  argument in brackets, a rest argument after `.`), and a docstring.
- **R28.** In a function definition, a string literal that is the first of two or more body
  forms MUST be the docstring; a lone string body MUST be the body (`(define (f) "str")`
  returns `"str"` and has no docstring).
- **R29.** `define-command` MUST be a syntax error, at expansion time, when: NAME is not an
  identifier; a parameter is not an identifier; `#:effect` is not one of the identifiers
  `pure`, `local`, `reversible`, `external` (`effect class must be one of pure, local,
  reversible, external`); there is no body form; `#:interactive` is given for a command with
  no parameter list. The effect class MUST default to `reversible`.
- **R30.** In `define-command`, a string literal followed by at least one more form MUST be
  the docstring; otherwise the docstring is `""` and the string is the body.
- **R31.** `define-command` MUST bind NAME to a command value and register the command with
  its name, effect class, docstring, source file (relative to the repository root when inside
  it) and the line of the form.
- **R32.** Run as a command with arity N: with N = 0 it takes no arguments; else it takes the
  invoke's arguments when there are some, or, when there are none and `#:interactive` is
  given, the arguments SPEC reads; when the count is not N it MUST fail with `NAME: takes N
  argument(s)` (`, and has no #:interactive to read them` added when no SPEC is given). SPEC
  is a string of Emacs's interactive codes (`s n N b B f F D c r d i p P`, one per line, a
  leading run of `*`, `@`, `^` ignored) or an expression whose value is the argument list;
  an unknown code MUST fail naming the codes. The codes' meanings are in
  control-library.md.
- **R33.** Calling a command value as a function MUST run its body directly with the given
  arguments, in the caller's command and invoke context; `run-command` runs it through the
  core instead (control-library.md).

### Errors and conditions

- **R34.** `(error FMT ARG ...)` and `(user-error FMT ARG ...)` MUST raise an `exn:fail:user`
  whose message is `(format FMT ARG ...)`. FMT MUST be a string; otherwise the call MUST fail
  with an argument error `error: contract violation expected: a format string` (or
  `user-error: ...`). Racket's `(error 'who "~a" x)` form is thus refused.
- **R35.** When a command's body raises an `exn:fail` that does not carry an edom error kind,
  the command MUST fail with kind `control-error` and the exception's message unchanged; an
  exception that carries a kind (an `exn:fail:edom`: an error reply of the core, `quit`, an
  `effect-denied`) MUST keep its kind.
- **R36.** `quit` is an `exn:fail:edom` whose kind is `"quit"`, raised when the owner leaves a
  prompt (`C-g`).
- **R37.** `(condition-case VAR BODYFORM HANDLER ...)` MUST evaluate BODYFORM; if it returns,
  that is the value; if it raises a value V that is not a break, the first HANDLER whose
  condition matches V MUST run with VAR bound to V and its last form's value is the value;
  when none matches, V MUST be raised again. A break (the runtime's cancellation) MUST NOT be
  caught.
- **R38.** The conditions: `quit` matches a `quit` (R36); `error` matches every `exn:fail`
  except `quit`; `t` matches every raised value; any other error symbol as R69 and R74 say.
- **R39.** *Withdrawn: replaced by R69.*
- **R40.** *Withdrawn: replaced by R70 and R71.*
- **R41.** `(error-message-string C)` MUST be `"Quit"` for a `quit`, the message for any other
  exception, and Racket's display form of any other value.

### Numbers

Numbers are Racket's: exact integers of any size, exact rationals, floats (and complex
numbers that Racket's own functions may answer). `+ - * = < <= > >= min max abs` and the
predicates are Racket's.

- **R42.** `(/ A B ...)` MUST, when every argument is an exact integer, divide left to right
  truncating toward zero (`(/ 7 2)` is 3, `(/ -7 2)` is -3) and fail with
  `exn:fail:contract:divide-by-zero` `/: Arithmetic error` on a zero divisor; when any argument
  is a float it MUST divide in floats (`(/ 7 2.0)` is 3.5, a zero divisor giving an infinity
  or NaN). `(/ A)` MUST be `(quotient 1 A)` for an exact integer and `(/ 1.0 A)` otherwise.
  A character argument counts as its code; any other non-real MUST fail with an argument
  error `number-or-marker-p`.
- **R43.** `(% A B)` MUST be the remainder with A's sign; A and B MUST be exact integers, else
  an argument error `integer-or-marker-p`.
- **R44.** `(mod A B)` MUST be the modulus with B's sign: Racket's `modulo` for exact integers,
  else `x - y*floor(x/y)` in floats (`(mod -7 2)` is 1).
- **R45.** `(1+ N)` and `(1- N)` MUST add and subtract one; a character counts as its code.
- **R46.** `(floor N [DIVISOR])`, `ceiling`, `truncate` and `round` MUST answer an exact
  integer, of N or of N/DIVISOR computed exactly when both are exact (`(floor 7 2)` is 3); a
  DIVISOR of `#f` or `'()` is none. `round` MUST round halves to even (`(round 2.5)` is 2,
  `(round 3.5)` is 4).
- **R47.** `(float N)` MUST be N as a float.
- **R48.** `(random [LIMIT])` MUST answer a non-negative exact integer below LIMIT when LIMIT
  is a positive exact integer, and one below 4294967087 otherwise (R73).

### `format`

- **R49.** `(format FMT OBJ ...)` MUST copy FMT, replacing each directive with the
  conversion of an argument. FMT MUST be a string, else an argument error `format: contract
  violation expected: string?`. A directive is `%`, then an optional field number `N$`, flags
  from `- + space 0 #`, an optional width (decimal), an optional precision `.DIGITS`, then one
  conversion character. Racket's `~` directives MUST NOT be directives (`~a` is two
  characters).
- **R50.** Printing: the **princ form** of a value is the string itself for a string; `nil`
  for `#f`, `'()` and void; `t` for `#t`; the name for a symbol; the character for a
  character; decimal for an exact integer; R51's float form for any other real (an exact
  rational is printed as a float); `(A B ...)` with each element's princ form, and
  `(A ... . D)` for an improper list; `[A B ...]` for a vector; Racket's display form for
  anything else (`#<command NAME>`, hash tables, procedures). The **prin1 form** is the same
  except that a string is in double quotes with `"` and `\` escaped by a backslash (nothing
  else escaped), and a character is `?` followed by it; elements of lists and vectors use the
  prin1 form.
- **R51.** A float prints as Racket's shortest representation, with `.0` added when it has
  neither `.` nor `e` (`1.0`, `0.5`, `1e+100`); NaN prints as `0.0e+NaN` and the infinities
  as `1.0e+INF` and `-1.0e+INF`.
- **R52.** `%s` MUST insert the princ form and `%S` the prin1 form; a precision truncates
  that text to its first PRECISION characters.
- **R53.** `%d` (and `%i`, an extension: Emacs's `format` refuses it) MUST insert a decimal
  integer: an exact integer as it is, a float truncated toward zero, a character as its code.
  A PRECISION is the least number of digits, with zeros in front (`(format "%.3d" 7)` is
  `007`), for `%o`, `%x` and `%X` too; with a precision the `0` flag pads with spaces, as C's
  `printf`. `%c` ignores a precision.
- **R54.** `%o`, `%x`, `%X` MUST insert the integer (as `%d` takes it) in octal, lower-case
  hexadecimal or upper-case hexadecimal, a negative number as `-` and the digits of its
  magnitude; with `#`, the digits are preceded by `0`, `0x` or `0X`.
- **R55.** `%c` MUST insert a character, given as a character or as a code that is a Unicode
  scalar value (a non-negative integer below U+D800 or from U+E000 to U+10FFFF); anything else
  fails as R60 says.
- **R56.** `%f` MUST insert the number as a float with PRECISION digits after the point (6
  without one, no point when 0), rounded half to even on the exact value; `%e` as one digit,
  the point and PRECISION digits, `e`, the exponent's sign and at least two exponent digits;
  `%g` with PRECISION significant digits (6 without, 1 for 0), in `%e` form when the exponent
  is below -4 or at least PRECISION, else in `%f` form, trailing zeros and a trailing point
  dropped unless `#` is given. A NaN prints `nan` and the infinities `inf` and `-inf` in all
  three.
- **R57.** `%%` MUST insert `%` and take no argument (a width or flags given with it are
  ignored).
- **R58.** Flags and width: a numeric conversion (`d i o x X f e g`) prefixes `+` to a
  non-negative number with `+`, else a space with ` `. When the text is shorter than WIDTH it
  is padded to WIDTH characters: on the right with spaces with `-`; else, for a numeric
  conversion with `0`, with zeros after the sign; else on the left with spaces. `0` is ignored
  with `-`.
- **R59.** Arguments are taken in order; a field number `N$` takes the Nth argument (1-based)
  and the next directive without one takes the argument after it. Extra arguments MUST be
  ignored.
- **R60.** `format` MUST fail with an `exn:fail:contract` whose message is `format: WHY in
  FMT` (FMT in Racket's `~s` form) when: FMT ends inside a directive (`Format string ends in
  middle of format specifier`); a directive's argument does not exist (`Not enough arguments
  for format string`); a numeric directive's argument is not a real or a character, or `%c`'s
  is not a character or a scalar value (`Format specifier doesn't match argument type: %C and
  ARG`, ARG in prin1 form); the conversion is not one of R52 to R57 (`Invalid format operation
  %C`).
- **R61.** The same `format` MUST be used by `message`, `error` and `user-error`.

### `message`

- **R62.** `(message FMT ARG ...)` with FMT a string MUST show `(format FMT ARG ...)` (in the
  echo area and `*Messages*`, as the runtime routes it; see runtime.md) and return that string.
- **R63.** `(message nil)` (FMT `#f` or `'()`) MUST clear the echo area (show `""`) and return
  `#f`.
- **R64.** Any other FMT MUST fail with an argument error `message: contract violation
  expected: a format string`.

### Evaluated text

- **R65.** Evaluated text's forms MUST be evaluated one after another at the top level of one
  namespace with the control language, shared by every evaluation of the session: what one
  evaluation defines the next sees. Forms MUST carry the buffer's file (or the buffer's name)
  and its line numbers as their source.
- **R66.** When a form fails, the forms before it MUST stay evaluated, the forms after it
  MUST NOT run, and the error MUST be `FILE:LINE: MESSAGE` with kind `eval-error`, FILE the
  file's name without directory (or the buffer's name) and LINE the line Racket names in that
  source, else the failing form's first line.
- **R67.** The result MUST be `=> VALUES` for `eval-last-sexp` and `eval-expression` (`=>
  #<void>` when every value is void) and `Evaluated N form(s) of NAME[ => VALUES]` otherwise;
  VALUES MUST be the last form's values in Racket's `print` form (`'(41 "a")`), joined by
  spaces, cut to 1000 characters followed by `...`.
- **R68.** `(user-error FMT ARG ...)` MUST raise an exception that is both an `exn:fail:user`
  (so R34, R35 and the `error` condition hold of it) and of the condition `user-error`;
  `error` MUST NOT raise one of the condition `user-error` (as in Emacs, where `user-error`
  is a kind of `error`).
- **R69.** A HANDLER's head MUST be a symbol or a non-empty list of symbols, and it matches
  a raised value V when one of them is `t` or is among V's conditions: its error symbol
  (R74) and that symbol's parents, as Emacs's `error-conditions`
  (`lisp/control/condition.rkt`; `quit` has no parent, every other chain ends at `error`, an
  unknown symbol is a child of `error`). A handler with no forms MUST have the value nil.
  Any other head MUST be a syntax error `a handler is (CONDITION FORM ...), CONDITION an
  error symbol such as error, quit or user-error, a list of them, or t`; VAR MUST be an
  identifier.
- **R70.** `(ignore-errors BODY ...)` MUST be BODY's last value (nil for no forms), or nil
  if BODY raises an `error` (R38); `quit` and breaks go through. `(signal CONDITION DATA)`
  MUST raise CONDITION (any error symbol but `t`; anything else is an argument error) with
  the message Emacs prints for it: for `error`, DATA's first item if it is a string (else
  `peculiar error`), then `: ` and the other items printed with `%S`, separated by `, `; for
  `user-error`, the items printed with `%s`; for `file-error`, as `error` but printed with
  `%s` and `File error` when the first item is not a string; for `arith-error` and
  `wrong-type-argument`, `Arithmetic error` or `Wrong type argument` then `: ` and the items
  with `%S`; for any other symbol, its name then `: ` and the items with `%S`; `quit` raises
  R36's `quit`. There is no `catch` or `throw` on the surface.
- **R71.** `(unwind-protect BODYFORM UNWIND ...)` MUST be BODYFORM's value, and MUST run the
  UNWIND forms in order whenever BODYFORM ends: by returning, by raising, or by a break.
- **R72.** `(/ A)` MUST convert A first (a character counts as its code, so `(/ ?a)` is 0)
  and fail with `/: Arithmetic error` (`exn:fail:contract:divide-by-zero`) for an integer
  zero.
- **R73.** `%`, `mod` of integers, and `floor`, `ceiling`, `round`, `truncate` with a
  DIVISOR, MUST fail on a zero divisor with `exn:fail:contract:divide-by-zero` `WHO:
  Arithmetic error` (WHO the function's name), as `/` does. `(random LIMIT)` above
  4294967087 and `(random t)` are as control-library.md R105.

- **R74.** A raised value's error symbol MUST be: the symbol the library signalled it with
  (`user-error`; `search-failed` for a failed search; `invalid-regexp` for a regexp the
  translator refuses; `args-out-of-range` for `number-sequence`'s SEP of 0 and
  `string-to-number`'s BASE); for Racket's exceptions, `arith-error` (division by zero),
  `wrong-number-of-arguments` (arity), `void-variable` (an unbound variable),
  `invalid-function` (a non-procedure applied), `args-out-of-range` (an index or position
  out of range), `wrong-type-argument` (any other contract error), `file-missing` (a file
  that does not exist), `file-already-exists`, `file-error` (any other file system error);
  for the core's errors, `quit` and `buffer-read-only` (kind `read-only`); else `error`. A
  value that is not an `exn:fail` has none, and only `t` matches it (D-20).

### Conditions, bounds and principals (2026-11-21)

- **R75.** `(signal CONDITION DATA)` with a DATA that is not a list MUST take it as the
  one-item list `(DATA)`. `signal` MUST NOT be able to raise a break or a value that is not an
  `exn:fail`: every symbol but `t` gives an `exn:fail:user` (an `exn:fail:edom` of kind
  `quit` for `quit`), so the core always sees kind `control-error` or `quit` (R35).
- **R76.** In a `condition-case`, VAR MUST be an identifier, else Racket's `condition-case:
  bad syntax` at expansion; a head that is a keyword (`#:k`), a number, a string or an empty
  list MUST be R69's syntax error. A symbol no table names (`eror`) MUST be accepted as a
  child of `error` and so matches only a value signalled with that very symbol: a misspelt
  handler never matches anything else (decision D-20).
- **R77.** Matching MUST NOT run code of the raised value: the conditions of V are computed
  from V's struct type, its edom kind, its errno and its message only (`exn-condition`,
  `lisp/control/condition.rkt`); a value a guarded package raised is the runtime's rebuilt
  copy (runtime.md R63, R71) by the time a handler sees it.
- **R78.** A regexp refused in a search of any buffer MUST have the error symbol
  `invalid-regexp`, as in a string function: a core buffer's refusal (kind `bad-input`,
  message starting `Invalid regexp`, control-library.md R17) and a Lisp buffer's
  (`lisp/control/text.rkt`) alike; a search the core stops at its time bound (kind
  `search-too-long`) has the symbol `error`. (Divergence D1.)
- **R79.** `format`'s field width and precision MUST each be at most 1,000,000; a larger one
  MUST fail as R60 does with `Format width too large` (resp. `Format precision too large`),
  before any text is made. (Divergence D2.)
- **R80.** Evaluated text MUST run as the principal whose request started it: the owner for a
  key, `M-x` or a prompt the owner answered; remote control, confined, for its `eval`
  (runtime.md R65, R89). An invoke serving a Lisp command's `run-command` MUST be refused
  with `effect-denied` before anything is read, so no guarded package can have the owner's
  evaluator run text it chose. Remote control refuses `control-eval` by property (SEC-0088).
- **R81.** The closed surface (R4, R5) MUST NOT be relied on as a security boundary: it holds
  for `#lang control` files only, and a guarded package may be written in any language its
  inspector lets it load (`#lang racket/base` included). What holds a guarded package is the
  runtime's guard (runtime.md R82 to R90), and what holds the owner's evaluated text is
  nothing (it is the owner's).
- **R82.** A `require`d sibling file (R9) MUST be read through the requiring code's guard,
  with links followed (SEC-0089): from a guarded package, a sibling that is a link out of its
  directory is refused as any file outside it is; from the owner's directory, only files the
  host checked, from source, load (decision 0035).
- **R83.** Nothing in the language MUST bound the time a form takes or the memory it uses
  (bignum arithmetic, `expt`, a long `while`): an owner's command is stopped only by `C-g`
  (runtime.md R34) and the runtime's death; a guarded package's code likewise (runtime.md D5,
  D8).

- **R84.** (Second pass, 2026-11-21.) The princ and prin1 forms (R50) MUST terminate on a
  vector that contains itself, directly or through other vectors and lists (`aset` makes
  one: `(let ([v (vector 1)]) (aset v 0 v) v)`): an element already being printed MUST be
  printed as Emacs's `prin1` prints a cycle, `#N` with N its depth from the outermost
  (`[#0]`), so that `format`, `message`, `error`, `signal`'s message (R70) and
  `error-message-string` of such a value end. (Divergence D3.)

### Hardening, third pass (2026-11-22)

- **R85.** The princ and prin1 forms (R50), and so `format`, `message`, `error` and
  `error-message-string`, MUST bound what they make by the text, not only by cycles (R84):
  a value whose printed form would pass 16 MiB (a list that shares its parts, built in 64
  steps, `(list v v)` of `(list w w)` ..., prints 2^64 leaves though it holds 64 pairs)
  MUST stop at that size and fail as R60 does with `Format output too large`, or print a
  part met again as R84 prints a cycle. The owner's code formats values packages hand it
  (a hook's argument, a package's return), so the bound is what keeps one value from
  using all the runtime's memory. (Divergence D4.)

## 5. State and persistence

In memory, per runtime process:

- the registry of control Lisp variables (R25) and of noted functions (R27)
  (`lisp/runtime/variables.rkt`, `runtime/api.rkt`); they are gone when the runtime restarts
  (`reload-init`);
- the noted top-level form (R23), one at a time;
- the namespace of evaluated text (R65), for the runtime's life;
- the match data of the library, one per principal (control-library.md R107).

Nothing is written to disk by the language. Racket's compiled `.zo` files of control modules
are the build's concern (D-17).

## 6. Errors

| When | Kind on the wire (in a command) | Message |
| --- | --- | --- |
| unbound name in a module | (load fails) | Racket's `NAME: unbound identifier` (R4) |
| bad `require` | (load fails) | `require takes sibling .rkt files, such as "keys.rkt"` (R9) |
| bad `load` name | `control-error` | `load: contract violation`, expected a sibling .rkt file (R86) |
| bad `define-command` | (load fails) | the R29 messages, or syntax-parse's |
| bad `condition-case` handler | (load fails) | R69 |
| `error`, `user-error` | `control-error` | the formatted text (R34, R35) |
| non-string format to `error`/`message` | `control-error` | R34, R64 |
| `format` failures | `control-error` | R60 |
| `/` by an integer zero | `control-error` | `/: Arithmetic error` |
| wrong argument count to a command | `control-error` | R32 |
| a mode called with two arguments | `control-error` | R21 |
| owner left a prompt, not caught | `quit` | `Quit` |
| evaluated text fails | `eval-error` | `FILE:LINE: MESSAGE` (R66) |
| `#lang` other than control in evaluated text | `eval-error` | R2 |

A raised value that is not an exception is described as `raised V` for an atom (`~e` form)
and `raised a value that is not an exception` otherwise; an exception that is an impersonator
is described as `an error`, so that no package's printer runs with the caller's rights
(`raised-text`, SEC-0081).

## 7. Security

- The closed surface (R4, R5) keeps a `#lang control` file from naming Racket's file,
  process, evaluation or continuation primitives; it is not a boundary against a guarded
  package, which may be written in another Racket language (R81). Files, processes and the environment
  are reached only through library functions that go through the runtime's guard, as the
  package the code belongs to (runtime.md, control-library.md).
- `require` (R9, R10a) cannot reach a collection or a file outside the requiring file's
  directory tree by spelling; the runtime checks again that the file is the owner's
  (runtime.md). Evaluated text cannot load a reader (`#reader`, another `#lang`; R2).
- Error messages are made with `raised-text` (section 6) and evaluated values are printed as
  the package the forms ran as, so a package's custom printer never runs as another principal.
- Evaluated text runs only for a key, `M-x` or an answered prompt; an invoke serving a Lisp
  command's `run-command` is refused with `effect-denied` (`lisp/init/eval.rkt`).
- Attackers (threat model): a guarded control-Lisp package can raise any condition (R75) and
  its raised values are rebuilt before a handler sees them (R77); it can exhaust the
  runtime's memory through `format` (R79, D2) or arithmetic (R83); it cannot evaluate text
  as the owner (R80). Remote control's `eval` reads and runs text as a confined principal
  (R80, runtime.md R89). The variables and functions the language records (R25, R27) are one registry per
  runtime; who may read and replace them is control-library.md R120 (Divergence D19
  there), and a self-containing vector prints as a cycle and ends (R84).

## 8. Performance

- Expansion of a control module is Racket's macro expander; an uncompiled control module costs
  a second or more to load (D-13), a compiled one little. No bench measures this.
- `format` is linear in the length of FMT plus the printed arguments. No bound is measured.
- The language adds no round trip of its own: truth, arithmetic and `format` run in the
  runtime. (Round trips of the library are in control-library.md.)

## 9. Conformance

Tests are rackunit `test-case`s, cited by their description string. `C` is
`lisp/control/tests/control-test.rkt`, `E` is `lisp/init/tests/eval-test.rkt`, `L` is
`lisp/control/tests/load-test.rkt`.

| Rule | Test |
| --- | --- |
| R1 | `C::"define-command registers name, effect, docstring and source"` (a `#lang control` fixture loads); the rest of Racket's syntax unchecked |
| R2 | `E::"nothing but the control language"` (`#reader`, `#lang racket/base`); `E::"an error says the line of the form, or of the read error; earlier forms stay"` (nothing to evaluate) |
| R3 | `E::"an error says the line of the form, or of the read error; earlier forms stay"` |
| R4 | `C::"the language is closed: no require, no unlisted Racket bindings"` |
| R5 | `C::"the language is closed: no require, no unlisted Racket bindings"` (`define-syntax`) |
| R6 | `C::"the replaced names are unbound"` |
| R7 | unchecked |
| R8 | unchecked |
| R9 | `C::"require takes sibling files only"`, `C::"the language is closed: no require, no unlisted Racket bindings"` |
| R10 | unchecked (the guide's configuration in `tests/integration/fixtures/guide/config/init.rkt` relies on it) |
| R10a | `E::"nothing but the control language"` |
| R86 | `L::"load with NOERROR runs nothing when the file is missing"`, `L::"load runs a present sibling, checked as the owner's other files"`, `L::"a sibling the host did not check is refused, NOERROR or not"`, `L::"an error inside the loaded file is raised, not taken for a missing file"`, `L::"without NOERROR a missing file is an error"`, `L::"load takes sibling .rkt files only"` |
| R11 to R17 | `C::"truth: nil and #f are false, and the conditionals say so"` (R14's `[TEST]` and `=>` clauses unchecked) |
| R18 | `C::"hash tables, vectors and sequences"` (`seq-filter`); `filter` itself unchecked |
| R19 | unchecked as a general rule |
| R20 | `C::"the reference's examples expand"` (expansion only; the value is unchecked) |
| R21 | `C::"a minor mode's name reads it and runs it; #'NAME and a quoted name are commands"` (the two-argument error unchecked) |
| R21a | `C::"a minor mode's name reads it and runs it; #'NAME and a quoted name are commands"` (`set!` error unchecked) |
| R22 | `C::"a minor mode's name reads it and runs it; #'NAME and a quoted name are commands"` |
| R23 | unchecked for modules (runtime.md covers the init file's error line) |
| R24, R25 | `C::"define takes a docstring after the value; a function's string body stays one"`, `C::"symbol-value reads a setting, else a variable"`, `E::"a buffer's forms define commands, keys and variables"`, `E::"a variable of a control module is noted with its file and line"` |
| R26 | `C::"advice-add on a function this Lisp defined runs around every call to it"`, `C::"an advisable function keeps its name and arity, so hooks still see them"` |
| R27 | unchecked |
| R28 | `C::"define takes a docstring after the value; a function's string body stays one"` |
| R29 | `C::"define-command checks its syntax at expansion time"`, `C::"a command with arguments takes them, or reads them as #:interactive says"` |
| R30, R31 | `C::"define-command registers name, effect, docstring and source"` |
| R32 | `C::"a command with arguments takes them, or reads them as #:interactive says"`, `C::"the interactive codes f, F, D, c, d, i and N read what Emacs's do (decision 0095)"` (unknown code unchecked) |
| R33 | `C::"define-command registers name, effect, docstring and source"` (`fixture-calls` calls `fixture-default`) |
| R34 | `C::"errors in a command body are reported with kind control-error"` (message); the non-string FMT error unchecked |
| R35 | `C::"errors in a command body are reported with kind control-error"` |
| R36 to R38, R69 | `C::"condition-case catches quit, and error does not"` |
| R68, R69, R74 | `C::"condition-case matches Emacs's error symbols and their parents"` |
| R41 | `C::"condition-case catches quit, and error does not"` (`"Quit"`); other cases unchecked |
| R42 to R47 | `C::"arithmetic as Emacs's"` (characters, `(/ A)`, `%`'s type error unchecked) |
| R48 | `C::"the library's numbers and sequences as Emacs's (string-to-number, nth, elt, seq, number-sequence, random)"` |
| R49, R52, R57 | `C::"message says a line"` |
| R50 | `C::"message says a line"`, `C::"a command with arguments takes them, or reads them as #:interactive says"` (`%S` of `#f` is `nil`); lists, vectors, floats unchecked |
| R51 | unchecked |
| R53 to R56 | `C::"message says a line"` (`%c`, `%x`, `%o`, `%.2f`, a precision of `%d` and `%x`); `%d` of floats, `%X`, `#`, `%e`, `%g` unchecked |
| R58 to R60 | unchecked |
| R61 | `C::"errors in a command body are reported with kind control-error"`, `C::"message says a line"` |
| R62, R63 | `C::"message says a line"` |
| R64 | unchecked |
| R65 | `E::"a buffer's forms define commands, keys and variables"` |
| R66 | `E::"an error says the line of the form, or of the read error; earlier forms stay"` |
| R67 | `E::"a buffer's forms define commands, keys and variables"` (the 1000-character cut unchecked) |
| R68 to R70 | `C::"user-error is a condition of its own; handlers name lists and Emacs's conditions"` |
| R71 | `C::"unwind-protect runs its unwind forms however the body ends"` (a break unchecked) |
| R72, R73 | `C::"the library's numbers and sequences as Emacs's (string-to-number, nth, elt, seq, number-sequence, random)"` |
| R75 | `C::"user-error is a condition of its own; handlers name lists and Emacs's conditions"` (`signal` of symbols); a non-list DATA unchecked |
| R76 | `C::"condition-case matches Emacs's error symbols and their parents"` (unknown symbols); the VAR and keyword-head syntax errors unchecked |
| R77 | untested as a property; `lisp/runtime/tests/package-test.rkt::"a chaperoned exception's accessor runs under the package's guard"` covers the rebuilt copy |
| R78 | `lisp/control/tests/control-test.rkt::"a regexp refused in a search of a buffer is invalid-regexp"` (a Lisp buffer); a core buffer's `bad-input` unchecked |
| R79 | `lisp/control/tests/control-test.rkt::"a format width or precision over a million is an error, not a padding"` |
| R80 | `tests/integration/tests/eval.rs::a_lisp_command_cannot_have_text_evaluated`; `tests/integration/tests/remote_control.rs::eval_runs_as_the_principal_under_its_grants_and_is_undone`; `E::"nothing but the control language"` |
| R81 | a statement of scope; `lisp/runtime/tests/package-test.rkt::"a package cannot use ffi/unsafe or claim to be another package"` shows a `#lang racket/base` package held by the guard |
| R82 | `lisp/runtime/tests/package-test.rkt::"a link in a package's directory does not reach outside it"` (a read, not a `require`); `tests/integration/tests/owner_config.rs::files_not_checked_or_outside_the_directory_are_not_loaded` |
| R83 | a statement of absence; untested |
| R84 | `C::"a vector that contains itself prints as a cycle and ends"` |

Unchecked: R7, R8, R10, R19, R23, R27, R51, R58, R59, R60, R64; partly unchecked: R1,
R14, R18, R20, R21, R21a, R32, R34, R41, R42 to R47, R50, R53 to R56, R67, R71.
Of the rules added on 2026-11-21: R77, R78, R79, R83 untested; R75, R76, R82 in part (7 of
9 with an untested part).
Of the third pass's (2026-11-22): R85 untested.

| Rule | Test |
|---|---|
| R85 | untested (D4) |

### Tests to tag

Cited but not yet carrying a `spec:` comment for the rule (tests are not changed in a docs
pass): the tests the table cites for R75, R76, R77, R80, R81 and R82.

## 10. Divergences

- **Racket's list functions keep Racket's meaning.** `car`, `cdr`, `first`, `rest` of `'()`
  fail (Emacs: nil); `last` answers the last element (Emacs: the last cons); `substring` takes
  no negative indices; `map` needs lists of one length. These are on the surface under Emacs's
  or near-Emacs names.
- **Quoted `nil` is a symbol.** `'nil` and the `nil` inside `'(a nil)` are the symbol `nil`,
  which is true (R11 covers the variable only); only settings convert it (decision 0132).
  `format` prints it as `nil` either way.
- **Racket's numbers leak.** `1/2` reads as an exact rational and prints as `0.5`; `expt`,
  `sqrt`, `exp`, `log` are Racket's, so `(expt 2 -1)` is `1/2` (Emacs: 0), `(sqrt -1)` is
  `+i` (Emacs: NaN), `(log 0)` fails (Emacs: -inf); `integer?` is true of `2.0` (Emacs's
  `integerp` is not); `+`, `-`, `*`, `<` refuse characters while `/`, `1+`, `1-`, `floor`
  take them (R42, R45), and `char->integer` is not on the surface.
- **Evaluated values print as Racket's** (`=> '(41 "a")`, `#<void>`; R67), not with Emacs's
  `prin1` that `format`'s `%S` uses.
- **Strings.** Racket string literals are immutable, so `aset` on a literal fails; Emacs
  strings are mutable.
- **Mode names by spelling.** Any unbound identifier ending in `-mode` is a mode (R21); a
  misspelt mode is not an expansion error but a run-time read of a setting that does not
  exist.
- **D1.** R78: a Lisp buffer's refused regexp and a core buffer's (`bad-input` with a
  message starting `Invalid regexp`, `exn-condition` in `lisp/control/condition.rkt`) now
  have the symbol `invalid-regexp`. The core side is matched by its message's start, which
  the core's `Invalid regexp: ...` messages (`core/src/lisp_text.rs`) keep; a kind of its
  own would be firmer.
- **D2.** Resolved: R79's bound is checked before any text is made
  (`lisp/control/format.rkt:101-106`, `format-width-limit` at `:116`). The bound is per
  directive, so a format string of K directives can still make K million characters.
- **D3.** Resolved (third round, 2026-11-22): `print-object` keeps the lists and vectors it
  is inside and prints a vector already among them as `#N`. As found: R84: `print-object` (`lisp/control/format.rkt:30-45`) recurses into a vector's
  elements with no record of what it is printing, so `(format "%S" v)` of a vector that
  contains itself recurses until the runtime's memory is gone; a guarded package can do it
  to itself (R83), and the owner's code does it to any such value it is handed (a hook's
  argument, a package's return). The REPL's `=>` (R67) is Racket's `print`, which shows
  cycles with `#0=` and ends.
- **D4.** (Third pass, 2026-11-22.) R85: `print-object` and `print-list`
  (`lisp/control/format.rkt:33-69`) keep the path for cycles (R84) but no count of what they
  made, and R79's bound is per directive (D2): `(format "%S" v)` of a 64-level shared list
  builds strings without end on the runtime's heap until macOS kills the runtime (no
  per-package memory limit, runtime.md D8). Found by reading.

