# The control Lisp: a reference for Emacs users

edom is configured and extended in its control Lisp, `#lang control` (`lisp/control/main.rkt`),
a small Racket-hosted Lisp. The guides in `docs/guide/` are the tutorial path; this page is
the reference, for someone who knows Emacs Lisp: it covers the eight
things edom is built from (package, command, setting, variable, keys, hook, advice, mode), each
with its Emacs equivalent and an example, and then how to write a package. Where Emacs has a
name, edom uses it (decision 0059). Native packages, written in Rust, have the same concepts
under the same names; [`packages.md`](packages.md) says how to write one.

The configuration language is this Lisp, with Emacs's names, not Elisp (decision 0060): your
`~/.edom/*.rkt` files are Racket. Elisp (elisp-lite) is for running Emacs libraries as
packages (`elisp-package`), not for configuring edom.

The surface is closed: a file sees only the names `main.rkt` provides (definitions, control
flow, strings, lists, arithmetic, the library below and the editor's API), and `require`
takes only sibling files (`(require "keys.rkt")`). `(load "private.rkt" t)` runs a
sibling when the form runs rather than when the file is compiled, and with Emacs's NOERROR
(the `t`) a missing file is no error: it answers `nil` and runs nothing, so an init file can
load a file kept out of its repository (decision 0181). The file is checked as a required
one is; any other failure in it is said as an init failure. The wire contract beneath it is
`docs/reference/protocol.md`.

## The language in four rules

The syntax is Racket's (`define`, `let`, `lambda`, `#t`, `'(a b)`); the meaning of Emacs's
names is Emacs's (decisions 0130 to 0139):

- **What is false.** `nil`, which is `'()`, and `#f`. Every conditional (`if`, `when`,
  `unless`, `cond`, `and`, `or`, `not`, `null`, `while`) and every function that takes a
  predicate takes both as false and anything else as true, as Emacs takes nil; `t` is `#t`.
  Functions answer `#f` where Emacs answers nil as "no" (`char-after` at the end), and
  `'()` where Emacs answers an empty list. `(if c a)` without an else is nil, and `if`'s
  else is a body, as in Emacs. Quoted data may say `nil` and `t`: a setting takes them as
  `'()` and `#t`.
- **Positions** are 1-based, as Emacs's: `(point-min)` is 1, `(goto-char 1)` is the start,
  `(point-max)` is one more than the buffer's length, and every function that takes or
  answers a position counts so. A node's offset in the tree (`set-buffer-position`,
  `buffer-position-at`) counts from 0: it is the tree's, not a buffer position.
- **`format`, `message` and `error` take Emacs's directives**: `%s` (as `princ` prints),
  `%S` (as `prin1` prints: a string in quotes), `%d`, `%o`, `%x`, `%X`, `%c`, `%f`, `%e`,
  `%g`, `%%`, with flags, width and precision (`%-10s`, `%05d`, `%.2f`) and field numbers
  (`%1$s`). `~a` is two characters, not a directive. `nil` and `#f` print as `nil`, `#t`
  as `t`, a list as `(a "b" 3)` with `%S`.
- **Keywords**: `#:` for edom's own forms (`define-command`'s `#:effect`, `use-package`'s
  `#:bind`); Emacs's functions take Emacs's arguments, positional, and Emacs's `:keywords`
  where Emacs has them (`advice-add`'s `:around`, `make-hash-table`'s `:test`). A command, a
  keymap and a setting are named by a symbol (`'forward-word`, `global-map`,
  `edom-helia-author`).

## Where the Lisp runs

- **Your init**, `~/.edom/init.rkt` (decision 0035), loads at every start and on
  `reload-init`, which restarts the Lisp and takes back everything the old files
  set: keys, commands, hooks, modes, and settings the files no longer set.
- **A package**: a file that says `(define-package NAME ...)`, loaded as one (an init file, or
  a `--package` file). Disabling it takes away everything it made.
- **Evaluated text**: `eval-buffer`, `eval-region`, `C-x C-e` and `M-:` in a control Lisp
  buffer evaluate its forms as an init file's.

Lisp never runs on the render thread, and nothing waits for it: code that asks you
something (`read-string`, below) waits for the answer on its own, while keys, other commands
and hooks go on (decisions 0075, 0094). That is a command, a hook function, a process
callback or an init file while it loads.

## Package

Emacs: `provide`, `require`, `use-package`, `package.el`'s metadata.

```racket
#lang control
(define-package my-notes
  #:version "0.1"
  #:description "Small commands for notes"
  #:depends (helia))
```

`list-packages` shows it beside the native packages, `(package-disable 'my-notes)` and
`(package-enable 'my-notes)` (or `M-x package-disable`) take its commands, keys, settings,
hooks and modes away and give them back. `#:depends` names packages, native or Lisp, that
must be enabled for it to be. `(packages)` lists every package from a command.

An unmodified Elisp library loads with `(elisp-package "s.el")`: its interactive functions
become commands, and its `defcustom`s become settings of the package under their own
names, as Emacs knows them (`s-style`; decisions 0055, 0133). It runs as you, in your own
Lisp, so your code calls its functions directly, once you have approved its exact
content: the first time, edom asks "Run the Elisp library s 1.13.0 as you, with all your
rights? ~/.edom/elisp/s.el, sha256:...", and your init waits for the answer. A changed
file is another library and is asked about again; one you do not approve is not loaded,
and the echo area says so (SEC-0169, security/principals R72).

| Emacs | edom | What it does |
|---|---|---|
| (none; Emacs runs every library as you) | `M-x approve-library` | Ask for a library's file or directory and whether it runs as you; reload-init loads it |
| (none) | `M-x unapprove-library` | Stop an approved library running as you, from the next start of your Lisp |
| (none) | `M-x list-approved-libraries` | Show the approved libraries, their versions and content hashes |

Approvals are kept, sealed, in `owner-libraries` beside edom's trust file; nothing sets
them but your answer. There is no setting for them.

Packages from elsewhere are declared with `use-package`, below under Packages.

## Command

Emacs: `defun` with `interactive`; `M-x`; `call-interactively`.

```racket
(define-command upcase-word-at-point #:effect reversible
  "Upcase the word at point."
  (define w (word-at))
  (when w
    (delete-region (first w) (second w))
    (insert (string-upcase (third w)))))
```

- **Effect class** (`#:effect`): `pure` (reads only), `local` (UI state: point, windows,
  prompts), `reversible` (edits, undoable; the default) or `external` (outside the editor:
  files, programs, the network). A command may run only commands of its class or below. Keyboard
  macros and agents are meant to ask before an `external` one; that is not enforced yet. Emacs has nothing like it.
- **Docstring** is the string before the body, as in Emacs; `describe-function` (`C-h f`) and
  `describe-key` (`C-h k`) show it with the file and line of the definition.
- **Arguments** (decision 0075): `(define-command (greet name times) ...)` takes them as
  Emacs's commands do. A caller gives them (`(run-command 'greet "Ada" 2)`); run from a key or
  `M-x` with none, the command reads them as `#:interactive` says, Emacs's `interactive`: a
  string of its codes, one argument a line, or an expression whose value is the list of them.

  ```racket
  (define-command (greet name times) #:interactive "sWho: \nnTimes: "
    "Greet NAME, TIMES times."
    (insert (format "%s×%s" name times)))
  (define-command (pick-two a b) #:effect local
    #:interactive (list (read-string "First: ") (read-string "Second: "))
    "Say two things."
    (message "%s and %s" a b))
  ```

  The codes (decisions 0075, 0095), Emacs's:

  | Code | Argument |
  |---|---|
  | `s` | a string, read with the prompt that follows (`read-string`) |
  | `n` | a number, read (`read-number`) |
  | `N` | the prefix argument as a number, or with none a number read |
  | `b`, `B` | an existing buffer's name; any buffer name |
  | `f`, `F` | an existing file's name; any file's (`read-file-name`), absolute |
  | `D` | an existing directory's name (`read-directory-name`) |
  | `c` | a character, the next key typed (`read-char`) |
  | `r` | two arguments: the region's beginning and end; an error without a region |
  | `d` | point, a number |
  | `i` | nothing: `#f` (Emacs's nil) |
  | `p`, `P` | the prefix argument as a number (1 without one); the raw prefix argument |

  A spec may start with `*`, `@` or `^`, which change nothing (a read-only buffer refuses
  the edit anyway). Not supported: `a`, `C`, `e`, `k`, `K`, `m`, `M`, `S`, `U`, `v`, `x`,
  `X`, `z`, `Z`; read those with an expression. A command
  defined with a bare name takes none, and reads `(prefix-arg)` (the raw prefix argument, an
  integer or `#f`, Emacs's `current-prefix-arg`), `(prefix-numeric-value)` (1 without one)
  and `(invoke-args)` (the arguments a caller gave, a list) itself.
- **One undo step**: each batch of edits a command sends is one transaction of the log, and
  all of a command's transactions are one undo step in each buffer it edits.
- **Running another**: `(run-command 'forward-word)` runs a command as the core would from a
  key, checked against the caller's class, its edits in the caller's undo step;
  `(run-command 'find-file "~/x.txt")` passes arguments; `#:prefix-arg 4` and `#:buffer id`
  set those. Calling a command defined in the same file as a function, `(shout)`, runs its body
  in place.
- **A command reference** is the same everywhere one is expected (`run-command`, the key
  forms, `advice-add`): a command value (`shout`) or a symbol (`'forward-word`); a string,
  a name read at run time, is taken too. In the key forms a bare name stands for the
  command of that name, which need not be defined yet.

### Progress

Emacs: `make-progress-reporter`, `progress-reporter-update`, `progress-reporter-done`
(decision 0102). A long command shows its progress in the mode line:

```racket
(define r (make-progress-reporter "Counting" 0 100))   ; MESSAGE [MIN MAX]
(progress-reporter-update r 50)                         ; VALUE [SUFFIX]: 50%
(progress-reporter-done r)                              ; or the command ends
```

`C-g` right after the command, and `M-x progress-cancel`, cancel the jobs that report
progress: a fetch, a version control job.

### Reading from the minibuffer

Emacs: `read-string`, `completing-read`, `y-or-n-p`, `yes-or-no-p`, `read-number`,
`interactive`, `condition-case` (decision 0075).

The readers return your answer to the code that asks:

```racket
(define-command ask-name #:effect local "Ask for a name, then insert it."
  (let ([name (read-string "Name: " "Ada")])
    (insert "Hello, " name)))

(define-command pick-theme #:effect local "Load a theme picked from a few."
  (run-command 'load-theme (completing-read "Theme: " '("paper" ember ("dusk" "the dark one"))
                                            nil t #:category 'theme)))

(define-command careful "Delete the buffer's text if you say so."
  (when (y-or-n-p "Delete everything? ")
    (delete-region (point-min) (point-max))))
```

- `(read-string PROMPT [INITIAL-INPUT HISTORY DEFAULT-VALUE])`, Emacs's, reads any text; an
  empty answer is DEFAULT-VALUE when one is given. HISTORY names the list `M-p` and `M-n`
  walk; with `(setopt savehist-mode #t)` the histories are kept across runs.
- `(completing-read PROMPT COLLECTION [PREDICATE REQUIRE-MATCH INITIAL-INPUT HIST DEF])`,
  Emacs's, offers COLLECTION (strings, symbols, or `(TEXT ANNOTATION)` lists) that
  PREDICATE, if given, is true of; as in Emacs, any text is taken unless REQUIRE-MATCH is
  true. edom's `#:category C` says what the candidates are for marginalia: `command`,
  `variable`, `package`, `theme`, `workspace`, `buffer`, `bookmark` or `project`. An
  ANNOTATION is shown beside its text unless marginalia annotates the candidate itself
  (or its `M-A` says none). COLLECTION keeps its order, after what you picked last from
  the same category, or with no category from the same HIST, most recent first.
- `(setopt completions-sort 'historical)`, the default, is that order for every prompt: what
  you picked from this kind of list most recently first (`M-x`'s commands, the files opened
  in a file prompt's directory). `'alphabetical` sorts the lists whose order means nothing
  alphabetically; `#f` (Emacs's nil) orders by the best match alone (decision 0200).
- `(minibuffer-contents)`, Emacs's: what is typed in the open prompt, and
  `(minibuffer-set-candidates CANDIDATES)`, edom's: the candidates it shows from now on, in
  your order and matched by you, for a search whose results come from elsewhere. Both only
  for a prompt your code opened (else `#f`), and never a password. Call them from a timer
  the command sets before it asks, and cancel it after:
  `(run-with-timer 0.2 0.2 (lambda () (when (minibuffer-contents) ...)))`.
- `(y-or-n-p PROMPT)`: `y` or `n`, answered with the one key; `(yes-or-no-p PROMPT)`: `yes`
  or `no` typed out and entered. Both return `#t` or `#f`.
- `(read-number PROMPT [DEFAULT])`: asks again until the answer is a number.
- `(read-passwd PROMPT [CONFIRM] [DEFAULT])` (decision 0095): a password. It is drawn as
  bullets, kept in no history, entered only by a key you pressed, and the log's record
  of the typing is blanked when the prompt closes; remote control never sees it. With CONFIRM
  it is asked twice, and again until both agree. An empty answer is DEFAULT when one is given.
- `(read-file-name PROMPT [DIR] [DEFAULT] [MUSTMATCH] [INITIAL])`: a file's name, completed
  as `find-file` completes it. The input starts as DIR (the current buffer's default
  directory without one) followed by INITIAL. The answer is always an absolute path: DEFAULT
  (relative to DIR) when the input is left as it started, else what was typed, relative to
  DIR. With MUSTMATCH true a name that is not there is refused (`[No match]`) and asked
  again. `#:history` names the history, `file-name-history` by default. In a package's
  code, the file you pick is that package's to read for the session, with no question
  (and to write too with `#:to-write #t`): `list-grants` shows it, `revoke-grant` takes it
  back (spec/security/grants-trust.md#R58).
  `(read-directory-name ...)` is the same for a directory: with MUSTMATCH a file is refused.
  Emacs returns the name as typed; edom expands it, which callers did with
  `expand-file-name` anyway.
- `(read-char [PROMPT])`: the next character typed, a character (`#\a`; Emacs writes
  characters as integers, and Racket has a type of its own for them); `RET` is
  `#\return`.
- `(read-buffer PROMPT [DEFAULT] [REQUIRE-MATCH])`: a buffer's name, as the `b` code reads it.
- **The region** (decisions 0095, 0141): `(region-beginning)`, `(region-end)`,
  `(region-active-p)` and `(use-region-p)` are Emacs's. The region is evil's visual
  selection in the current buffer, or, without evil and in insert state, the active region
  between point and the mark; without one, `region-beginning` and `region-end` signal an
  error, as Emacs's do. `use-region-p` is false for an empty active region.
- **The command waits, nothing else does.** While the prompt is open keys work as ever, in
  the minibuffer and wherever you go, other commands (Lisp ones too) run, and hooks
  run. The time you take is not the command's: its budget (protocol section 9)
  stands still until the answer comes, and what it does next happens within the key that
  answered, as if a key had run it then.
- **`C-g`** (or anything else that leaves the prompt) signals `quit` in the command, as
  Emacs does. Uncaught, it ends the command (what it did before stays, in its undo step) and
  the echo area says `Quit`. `condition-case` catches it:

  ```racket
  (condition-case e
      (insert (read-string "Note: "))
    (quit (insert "(none)"))
    (error (message "failed: %s" (error-message-string e))))
  ```

  A handler names an Emacs error symbol or a list of them, and catches that error and its
  children: `quit`, `error` (any error but `quit`, as in Emacs), `user-error`,
  `arith-error`, `wrong-type-argument`, `args-out-of-range`, `file-error`,
  `search-failed`, `invalid-regexp`, ...; `(t FORM ...)` catches anything. `VAR` is bound
  to the condition.
  `ignore-errors`, `unwind-protect` and `(signal 'error '("msg"))` are Emacs's.
- A prompt is `local`: a `pure` command cannot open one. What it returns
  goes back to the command, which stays held to its own class. One prompt is open at a time,
  as Emacs's minibuffer without recursive minibuffers: a second is refused with
  `minibuffer-active`. The edits made before the prompt are sent before it opens, so the
  you see them; edits before and after the prompt are one undo step.
- **Outside a command** (decision 0094) the readers work too:
  - *A hook function* waits for its answer, and the hook's later functions run after it,
    in order, as in Emacs; other events (keys, commands, other hooks) go on meanwhile. `C-g`
    ends that function only.
  - *A process callback* waits the same way. Output that arrives meanwhile is handed to
    the callback again at once, as Emacs runs process filters while the minibuffer reads.
  - *An init file* that asks while it loads waits for the answer with the editor up: the
    you see the prompt in the first frame, the commands and keys the files defined
    before it work, and the rest of the files load after the answer (only then do
    `use-package` declarations load and settings the files no longer set reset). `C-g`
    stops that file where it is, as an error in it would, and the next ones load.
  - A package's `#:config` and the code `eval-buffer` runs ask as the code around them.
  - What cannot wait is a setting's watcher, which runs inside the runtime's own loop: a
    reader there fails with `not-running`.
- `(message "Loaded %s" x)` says a line in the echo area and `*Messages*`, Emacs's `format`
  of its arguments, and returns it, as Emacs's does (decision 0076): `M-:` and `C-x C-e`
  show the value; `(message nil)` clears the echo area. A top-level form's value in an init
  file is not printed. `(error "No %s here" x)` and `(user-error ...)` signal an error
  whose message is the same `format`; a `user-error` is also its own condition, a child of
  `error`.

## Function

Emacs: `defun`, `funcall`, `symbol-function`, `fboundp`.

```racket
(define-function (my-notes-title path)
  #:effect pure
  "The title of the note at PATH."
  (string-append "Note: " path))
```

A function defined with `define-function` is a function of edom's registry (decision
0184): any language calls it by its name, as Emacs calls any `defun`. Your init calls a
native package's function, an approved Elisp library's or a package's the same way:
`(tally-count)`, `(s-snake-case "fooBar")`, `(funcall 'tally-count)`. A name nothing defines
is an error when the call runs: `NAME: unbound identifier`. Elisp finds the registry's
functions through `symbol-function`, `fboundp` and calls of names no `defun` defines.

- **Who may call it.** Your code calls any function. A package calls its own, and another's
  only when you allow it: `(use-package NAME #:grants ((function "other-function")))`. Its
  function runs as the package, whoever calls it, and held to the caller too.
- **Values** cross between languages as integers, strings, booleans and lists of these.
- **`run-command`** answers the command's value (`(run-command 'tally-words)` is the count).

## Setting

Emacs: `defcustom`, `setopt`, `setq-local`, `customize`.

A setting is a typed value in the core's registry: the core's own (`font`, `fill-column`,
`theme`, `candidate-rows`), a package's (`edom-helia-author`), or one the Lisp defines.

```racket
(setopt font "JuliaMono")
(setopt theme 'auto
        key-repeat '(180 20))       ; several at once, as Emacs's setopt
(setopt edom-helia-author "me")          ; a package's, PACKAGE-NAME; may be set before it loads

(define-command narrow-fill #:effect local "Fill at 60 here."
  (setq-local fill-column 60))      ; this buffer's own value

(define-setting greeting "hello" "What say-hello inserts." #:type string)
(define-command say-hello "Insert the greeting." (insert greeting))
```

- `(setopt NAME VALUE [NAME VALUE ...])` is the only setter. It checks the type, records the
  file and line, and works before the package that owns the setting loads. `reload-init`
  resets to its default each setting the init files no longer set.
- **Names** (decision 0133) are Emacs's: a package's setting is `PACKAGE-NAME`, as Emacs
  names a package's options (`edom-helia-author`, `edom-jinx-languages`, `edom-lsp-server-programs`,
  `edom-bookmark-sync-url`), and an Elisp package's `defcustom` keeps its own name. `C-h v`,
  `list-settings`, `setopt` and use-package's `#:custom` all use these names.
- `define-setting NAME DEFAULT ["doc"] #:type T [#:local? #t]`: inside a `define-package` the
  name is `PACKAGE-NAME` (a NAME written with the prefix keeps it). Types: `bool`, `int`, `number`, `string`, `path`, `size`
  (rows or a percentage), `value`, `(choice a b ...)`, `(list-of T)`, `(or T ...)`,
  `(cons A B)` (a pair, sent as a list: A's first item and B's rest). With
  `#:local? #t` a buffer may have its own value (`setq-local`).
- A native package's setting of type `program`, or of a type with `program` inside it,
  names programs edom runs (`edom-helia-executable`, `edom-lsp-server-programs`): only you set one, in an init file or with a command; a
  fetched package's `setopt` of it is refused (decision 0101). `define-setting` makes no
  such setting, and refuses the type `program` anywhere in its type: a Lisp package runs
  only the programs you granted it.
- NAME then reads the setting, from the core, each time it is used; elsewhere
  `(symbol-value 'edom-helia-author)` does. `set!` on a setting is an error. A choice reads back
  as the symbol it was set as (decision 0079): after `(setopt theme 'ember)`, `theme` is
  `'ember`, and a list of choices is a list of symbols.
- `describe-variable` (`C-h v`) shows a setting's type, value, default, buffer value, where it
  was set and defined, and its docstring, in `*Help*`; `M-x customize` (or `list-settings`)
  is the customize view, editing for the session and copying the `setopt` form for the init
  file. `M-x customize-set-variable` (or `set-variable`) sets one setting for the session
  from anywhere: its name with completion, then its value; `M-x customize-variable` shows
  the view at one setting.
- **Help** (decision 0079): `describe-function` (`C-h f`) describes a command, native or
  Lisp, or a function a control Lisp file defines at top level (its arguments, file and line,
  advice and docstring, a string before the body as in Emacs); `describe-symbol` (`C-h o`)
  shows every facet of a name, as Emacs's does (decision 0098): what it is as a function (a
  command, or a function of the control Lisp) and then, after a rule, what it is as a
  variable (a setting, a hook, a variable of the control Lisp). A minor mode is both a
  command and a setting. In
  `*Help*`, `TAB` and `S-TAB` move between links (`forward-button`, `backward-button`) and
  `RET` follows one.

## Variable

Emacs: `defvar`, `setq`.

```racket
(define my-width 80 "How wide my tables are.")
(set! my-width 100)
```

A top-level `define` with a docstring is a variable of the control Lisp; describe-variable
shows it and its place. Variables stay in the Lisp: only settings reach the core, are typed and
are listed by `list-settings`.

## Keyboard macros

Emacs: `start-kbd-macro`, `end-kbd-macro`, `execute-kbd-macro`, `kbd`, `last-kbd-macro`,
`defining-kbd-macro`, `executing-kbd-macro`, `name-last-kbd-macro`, `insert-kbd-macro`.

```racket
(define-kbd-macro tidy-line "C-a M-SPC C-e")    ; what insert-kbd-macro writes; a command
(keymap-set global-map "C-c t" 'tidy-line)
(define-command twice "Play the last macro twice." (call-last-kbd-macro 2))
(execute-kbd-macro (kbd "C-a hello SPC RET") 3)
(symbol-value 'last-kbd-macro)                  ; "C-a hello SPC RET"
(setopt last-kbd-macro "C-e ;")                 ; makes that the last macro
```

- Keys are text as `kbd` reads it: words separated by blanks, each a key by name (`C-a`,
  `RET`, `SPC`, `<f3>`) or plain characters typed one by one (`hello`). `kbd` returns its
  argument with runs of blanks made one space: edom's key strings are the keys.
- `execute-kbd-macro` plays after the command that calls it returns, not inside it (the
  core types the keys in slices, Lisp commands among them); `COUNT` 0 plays until a step
  fails. `start-kbd-macro` (`#t`: append), `end-kbd-macro` (a repeat count),
  `call-last-kbd-macro`, `name-last-kbd-macro 'NAME` and `insert-kbd-macro 'NAME` run the
  core's commands of those names.
- `last-kbd-macro`, `defining-kbd-macro` and `executing-kbd-macro` are settings of the
  core: read them with `symbol-value`; only `last-kbd-macro` may be set.
- Only the owner's code records and plays: a guarded package's call is refused. A step
  that would run an `external` command asks the owner first, once per playback.
  docs/spec/input/kmacro.md is the contract; elisp-lite has `kbd`, `execute-kbd-macro`,
  `start-kbd-macro`, `end-kbd-macro` and `call-last-kbd-macro` over the same commands.

## Keys

Emacs: `keymap-set`, `keymap-unset`, `define-keymap`, which-key's labels, evil's leader.

Every key form takes the keymap first, then the key, then the command or the label, as
Emacs's `(keymap-set KEYMAP KEY DEFINITION)`. A command of `#f` unbinds.

```racket
(keymap-set global-map "C-c u" upcase-word)             ; one key
(keymap-unset global-map "C-x C-f")                     ; Emacs's keymap-unset
(define-keys global-map                                 ; several keys at once
  "s-h" workspace-left
  "s-l" workspace-right
  "s-q" #f)                                             ; #f unbinds
(evil-define-key 'insert vterm-mode-map                 ; a terminal in insert state
  "s-h" workspace-left)
(keymap-label global-map "C-x r" "registers")           ; which-key's name for it

(leader "b y" copy-whole-buffer-to-clipboard "Copy buffer")  ; SPC b y, labelled
(leader-group "b" "Buffer")                                  ; names the prefix SPC b
(leader "q q" #f)                                            ; or (leader-unset "q q")
```

- Keys are written as Emacs writes them (`"C-c u"`, `"M-<f5>"`, `"s-O"`, `"SPC b y"`).
- **A keymap is named by Emacs's symbol for it** (decisions 0125, 0136), bare, and only so:
  `global-map`, `override-global-map` (above every mode's), evil's
  `evil-normal-state-map`, `evil-visual-state-map`, `evil-insert-state-map`,
  `evil-operator-state-map` and `evil-motion-state-map` (normal, visual and operator
  states), `NAME-map` of every mode (`shout-mode-map`, `toy-mode-map`), and the native
  modes' by Emacs's names: `dired-mode-map`, `magit-mode-map`, `git-rebase-mode-map`,
  `majutsu-mode-map`, `majutsu-op-log-mode-map`, `bookmark-bmenu-mode-map`,
  `wgrep-mode-map`, `helia-mode-map`, `agda2-mode-map`, `help-mode-map`, `Custom-mode-map`
  (`*Settings*`), `undo-tree-visualizer-mode-map`, `vterm-mode-map` (terminals),
  `xwidget-webkit-mode-map` (web pages), `eww-mode-map` (pages edom renders),
  `pdf-view-mode-map`, `special-mode-map`. The key forms take a list of them for several
  (`(define-keys (global-map eww-mode-map) ...)`). Help names them so too: `C-h k` says
  `in dired-mode-map`, `C-h m` lists the keymaps on in the buffer.
- `(evil-define-key STATE MAP KEY DEF ...)`, evil's, binds in MAP's part for evil's STATE:
  `STATE` is `'normal`, `'visual`, `'insert`, `'operator`, `'emacs`, `'motion` (normal,
  visual and operator) or a list of them, `MAP` a keymap's name, a list of them (edom's;
  evil takes one), or `'global` for evil's own state maps: `(evil-define-key 'normal
  dired-mode-map "h" dired-up-directory)`, `(evil-define-key 'insert vterm-mode-map "M-h"
  windmove-left)` for a terminal whose program has the keyboard.
- A binding the core refuses (a keymap nobody makes, a key it cannot read) is said in
  *Messages* with the file and line of the form, `keys.rkt:12: bind-key "C-c x" in layer
  "nope-map" rejected: ...`, and for an init file in the echo area too (decision 0126).
- The `leader` forms are the same with evil's leader map filled in and `SPC ` put before the
  key. In the leader layer `SPC` stands for the leader whatever its key: the settings
  `evil-leader-key` (`"SPC"`), `evil-leader-alt-key` (`"C-c SPC"`, the leader everywhere,
  evil or not), `evil-localleader-key` (`"SPC m"`) and `evil-localleader-alt-key`
  (`"C-c SPC m"`) say where it and a mode's localleader map are (decision 0142).
- `(localleader MAP KEY COMMAND [LABEL])` binds `KEY` in the localleader map of the mode
  keymap `MAP`: `(localleader dired-mode-map "d" dired-do-delete "Delete")` is `SPC m d` in
  normal state in dired, and `C-c SPC m d` without evil.
- A key bound to a keymap's name that is no command, `(evil-define-key 'insert
  vterm-mode-map "C-c w" evil-window-map)`, is bound to that keymap (decision 0145).
- Unbinding takes a binding away so that what is under it applies (a lower keymap's binding,
  or nothing). To make a key do nothing, bind it to `ignore`. `reload-init` without the line
  gives an unbound key back.
- `(keymap-set global-map "<remap> <kill-line>" my-kill)` remaps a command, as Emacs's
  `[remap kill-line]`: wherever the keymap applies, every key that would run `kill-line`
  runs `my-kill` (decision 0100); `keymap-unset` takes it away. `describe-key` says so.
- A key may be bound to a keymap, a prefix: use-package's `#:bind-keymap` and `:prefix-map`
  (below) do it; the keys after it are that keymap's.
- `describe-key` (`C-h k`) says what any key runs, its effect class and where it was defined.

## Hook

Emacs: `add-hook`, `remove-hook`, `run-hooks`, `inhibit-modification-hooks`.

```racket
(add-hook 'prog-mode-hook #'display-line-numbers-mode)    ; a command: a mode turned on
(add-hook 'text-mode-hook 'jinx-mode)                     ; the quoted name is the same

(define (note-saved)
  (message "saved %s" (buffer-name)))                     ; the saved buffer is current
(add-hook 'after-save-hook note-saved)
(remove-hook 'after-save-hook note-saved)
(hook-functions 'after-save-hook)
```

- Hooks have Emacs's names: `pre-command-hook`, `post-command-hook`, `after-save-hook`, `find-file-hook`,
  `kill-buffer-hook`, `after-change-functions`, `window-configuration-change-hook`, `NAME-hook`
  of each mode, `NAME-on-hook` and `NAME-off-hook` of each minor mode, and the rest
  describe-variable lists.
- **A function** is called with the hook's arguments (a buffer, for most) or with none if it
  takes none. **A command** may be added instead, as Emacs adds `#'display-line-numbers-mode`:
  its value (`my-command`), its name quoted (`'jinx-mode`), or `#'NAME`, which is Emacs's
  `(function NAME)`: a function this Lisp defines, else the command NAME, which need not
  exist yet. Each run of the hook runs the command as `M-x` would, with no arguments; a
  mode (a name ending in `-mode`) is turned on, as Emacs's mode functions are when Lisp
  calls them without an argument.
- **The hook's buffer is current** while its functions run (decision 0122), as in Emacs: the
  buffer the hook names (the buffer saved, opened, killed, turned to a mode, changed), or for
  a hook that names none (`post-command-hook`, `focus-in-hook`) the buffer current when it
  ran. So `buffer-name`, `point`, `insert`, `setq-local` and `(current-buffer-id)` are the
  hook's buffer's without `with-current-buffer`.

  | Hook | Current buffer |
  |---|---|
  | `after-save-hook`, `after-write-file-hook`, `find-file-hook`, `after-set-visited-file-name-hook`, `after-rename-file-hook`, `auto-mode-hook` | the file's buffer |
  | `NAME-hook` of a major mode, `after-change-major-mode-hook` | the buffer turned to the mode |
  | `NAME-hook`, `NAME-on-hook`, `NAME-off-hook` of a minor mode | the buffer it was turned on or off in (a global mode: the current one) |
  | `after-change-functions` | the buffer the transaction changed |
  | `terminal-command-end-hook`, `embark-after-export-hook` | the terminal's, the export's |
  | `kill-buffer-hook` | the buffer killed, which has gone by the time the functions run: they get its id and see no text (edom does not wait for the Lisp before a kill, invariant 5) |
  | `pre-command-hook`, `post-command-hook`, `window-configuration-change-hook`, `window-selection-change-functions`, `focus-in-hook`, `files-changed-hook`, `trust-changed-hook`, `trust-declined-functions` | the buffer current when it ran |
- **A function may run commands and edit** (decision 0121). The functions of one run of a
  hook run as a command of their own: what they edit is one undo step (after the command
  that caused the event, which has ended), `run-command` and `setq-local` work, a command
  they run runs in the hook's buffer (made current for it if keys act elsewhere), and a
  prompt waits for you. The run is held to `external`: a hook's functions are
  your code or that of a package you trusted, not of the command whose event they hear,
  and may do what a key may. What still holds them is the capability system (invariant 4):
  a program they start or a host they reach is the package's of the function that asks, as
  everywhere. `C-g` stops a run that has gone on too long.
- **Loops are cut as in Emacs.** `post-command-hook` runs after each command a key or `M-x`
  ran, once (for a Lisp command, when it has ended), and not for the commands a hook's
  functions or a Lisp command run. What the functions of `after-change-functions` change is
  not reported to them again (Emacs's `inhibit-modification-hooks`).
- A function that fails is said in *Messages* and the echo area, `Error in after-save-hook
  (note-saved): ...`, and the hook's other functions run. It may ask you
  (`read-string`, `y-or-n-p`): it waits for the answer, and the hook's next functions after
  it (decision 0094); `C-g` at the prompt ends that function only.
- `after-change-functions` hears each transaction: read it with `transaction-buffer`,
  `transaction-revision`, `transaction-source` (`"user"`, `"lisp"`, `"native"`, `"disk"`),
  `transaction-changes`,
  `transaction-kind` (`edit`, `undo`, `redo`) and `transaction-tree`.
- A package's hooks do not run while it is disabled; `reload-init` drops every Lisp hook and
  the files add theirs again. A hook the core does not know (`(add-hook 'no-such-hook f)`)
  is refused, and *Messages* says so with the file and line of the `add-hook` (decision
  0126).
- **Local hooks** (decision 0062): Emacs's `LOCAL` argument, `(add-hook 'after-save-hook f nil
  t)`, or `#:local? #t`, adds `f` to the current buffer's own value of the hook: it runs only
  for that buffer's events (the buffer an event names, or for an event that names none, such
  as `post-command-hook`, the buffer current when it fires), before the hook's global
  functions, and goes when the buffer is killed (after its own `kill-buffer-hook`). `(remove-hook
  'h f t)` and `(hook-functions 'h #:local? #t)` take the same argument. A local hook is added
  in a command or inside `with-current-buffer`; an init file has no buffer of its own.
  `DEPTH` is not supported and must be `#f`.

### Hooks of your own, and other packages' (decision 0186)

```racket
(define-hook my-ping-functions
  "Run when I ping, with the word pinged."
  #:args (word))
(add-hook 'my-ping-functions (lambda (word) (message "heard %s" word)))
(run-hook-with-args 'my-ping-functions "ping")   ; Emacs's; (run-hooks 'H) runs it with none
(add-hook 'tally-counted-functions               ; a native package's hook
          (lambda (buffer words) (message "%d words" words)))
```

- `define-hook` makes a hook every language hears: describe-variable lists it, the control
  Lisp and Elisp add functions to it, and a native package's hooks (tally's
  `tally-counted-functions`) are heard the same way, their functions called with the run's
  values in the order of `#:args`. Its package runs it, with `run-hooks` or
  `run-hook-with-args`; the run goes through the core to every runtime, and its functions
  run once the code that ran it is done (as every hook's functions do), not inside the call.
- Who may: a package adds functions to its own hooks and edom's, and to another's (the
  owner's or another package's) only with a `hook` grant naming it, `#:grants ((hook
  "my-ping-functions"))`; a hook defined `#:owner-only? #t` (and edom's
  `trust-declined-functions` and `tramp-cleanup-connection-hook`) no package hears at all.
  Only its own package and your init files run a hook, never another package, granted or not.
- **From Elisp**, `add-hook` and `remove-hook` of a hook edom runs (edom's, a mode's, a
  package's, one your control Lisp defined) add the function there too: a normal hook's
  function (`after-save-hook`) is called with no arguments, as in Emacs, with the hook's
  buffer current; an abnormal one's (`tally-counted-functions`) with the hook's arguments.
  `LOCAL` hooks and `after-change-functions` stay Elisp's own.

### Services answered from Lisp (decision 0186)

```racket
(define-function (my-annotate category candidate)
  #:effect pure
  "A note for my commands."
  (and (equal? category "command") (string-append "<" candidate ">")))
(provide-service 'annotate 'my-annotate)

(service-set 'mode-name (current-buffer-id) "Notes")            ; this buffer's mode name
(service-set 'url-keywords #f '(("ow" "https://owl.example/?q=%s")))
(service-set 'mode-name (current-buffer-id) '())                ; taken back
```

- **Answered later**: `annotate`, marginalia's service. The function, one this file
  defines with `define-function`, is called with the prompt's category (`"file"`,
  `"command"`, `"buffer"`, ...) and the candidate, and returns a string (empty: show
  nothing) or `#f` (the next annotator is asked). edom never waits for it: the prompt is
  drawn first without it, and again when the answer comes.
- **Pushed ahead of time**: what edom asks while it draws or reads a key, which never waits
  for Lisp (`provide-service` of one is refused `not-sync`). Per buffer: `mode-name` (1 to 40
  characters), `buffer-icon` (`file`, `terminal`, `folder`, `web`, `branch`),
  `keep-in-session` (`#t`/`#f`), `default-directory` (an absolute path); for every buffer
  (`#f`): `url-keywords` (`(KEYWORD URL)` pairs), `url-candidates` (`(NAME URL [TITLE])`),
  `hold-quit`. A value of the wrong kind is refused; `'()` takes yours back. A package's
  answers count while it is enabled, a buffer's go with it, and `reload-init` drops them.
- A package answers a service only with a `service` grant naming it, `#:grants ((service
  "annotate"))`; your init files answer any.

## Advice

Emacs: `advice-add`, `advice-remove`, `advice-member-p` (nadvice).

```racket
(define (twice orig . args) (apply orig args) (apply orig args))
(advice-add 'forward-char :around twice)     ; a native command
(define (note . args) (message "about to run"))
(advice-add 'my-command :before note)         ; a Lisp command
(define (greeting) "hi")
(advice-add 'greeting :around (lambda (orig) (string-append (orig) "!")))  ; a function
(advice-remove 'forward-char twice)
```

- `HOW` is one of Emacs's combinators (decision 0077):

  | HOW | Runs |
  |---|---|
  | `:around` | `(F ORIG ARGS ...)` in place of the original; `ORIG` runs it |
  | `:before`, `:after` | `(F ARGS ...)` before or after it; the original's value is returned |
  | `:override` | `(F ARGS ...)` in place of it |
  | `:before-while`, `:before-until` | `(F ARGS ...)`, then the original only if that was true (false) |
  | `:after-while`, `:after-until` | the original, then `(F ARGS ...)` only if it returned true (false) |
  | `:filter-args` | the original with the list `(F ARGS)` returns |
  | `:filter-return` | `(F VALUE)` of the original's value |

  A Lisp command's value is its body's; a native command's is `#t` (it ran; it raises if it
  failed).
- `(advice-add NAME HOW F PROPS)`: PROPS is Emacs's association list. `'((depth . D))`, D
  from -100 (outermost) to 100 (innermost), 0 by default, orders the advice; of one depth the
  newest is outermost. `'((name . my-advice))` names it: adding advice of that name again
  replaces it, and `(advice-remove NAME 'my-advice)` takes it off. `(advice-mapc F NAME)`
  calls `(F FUNCTION PROPS)` for each piece, outermost first.
- **On a command**, native or Lisp, named as anywhere else (a symbol, a string, a command
  value). It need not exist yet. Wherever a key, `M-x`, a prompt or `run-command` runs the
  command, the core hands it to the Lisp with its advice, and the innermost advice runs it as
  defined. A command's arguments are those it was invoked with (`invoke-args`), usually none,
  so an advice function takes `(orig . args)` or `args` and passes them on.
- **Effect classes are kept**: the advised run is held to the command's own class, whatever the
  advice does. An `:override` of a `local` command that edits is refused (`effect-denied`), as
  the command itself would be. `keyboard-quit` and `reload-init` cannot be advised.
- The command's edits and its advice's are one undo step. `describe-function` (`C-h f`) lists
  the advice, outermost first, with who added it and where.
- **On a function of the registry** (`define-function`, or a native package's): the same as on
  a command. A call through the core (from Rust, another runtime, Elisp's `funcall`) runs the
  advice; a call in the same runtime runs the advice its own package and the owner added. A
  native package's function answers at once on the editor's thread, which never waits for
  Lisp, so Lisp advice on it is refused (`not-sync`): advise the command that calls it.
- **The core keeps and decides all advice** (decision 0185), whatever its language: the owner's
  code advises anything but `keyboard-quit` and `reload-init`; a package its own commands and
  functions, and another's only with an `advise` grant naming it (`#:grants ((advise
  "other-command"))`), never one only the owner's code runs. Advice the core refuses is
  dropped and its reason shown in `*Messages*`. On a native command, Lisp advice runs outside
  the advice a native package put on it, whatever their depths. Elisp's `advice-add` on a name
  Elisp does not define goes to the core the same way.
- **On a function** defined at the top of a control Lisp file (`(define (greeting) ...)`):
  every call to it, from anywhere, runs the advice. A name that is such a function when
  `advice-add` runs is a function's; any other name is a command's.
- Advice belongs to the file that added it: it does not run while that file's package is
  disabled, and `reload-init` drops it all (the files add theirs again).
- Not advised by Lisp: a native command another native command calls inside the core (its
  native advice still runs), and a Lisp command called directly as a function
  (`(my-command)`), which runs its body; `run-command` runs it with its advice. Without a Lisp runtime (it died), an advised native command runs
  as defined.

## Mode

Emacs: `define-minor-mode`, `define-derived-mode`, `auto-mode-alist`, `evil-define-key`.

```racket
(define-minor-mode shout-mode
  "Insert in capitals."
  #:lighter " Shout"
  #:after-hook (message "shout-mode is %s" (if shout-mode "on" "off"))
  (setq-local fill-column (if shout-mode 40 '()))
  (when shout-mode (insert "!")))
(keymap-set shout-mode-map "C-c !" upcase-word)
(evil-define-key 'normal shout-mode-map "g u" upcase-word)
(add-hook 'shout-mode-on-hook #'auto-fill-mode)

(global-display-line-numbers-mode 1)   ; any mode is a function, as in Emacs
(define-command prose #:effect local "Fill and wrap here."
  (auto-fill-mode 1)
  (when (not visual-line-mode) (visual-line-mode 'toggle)))
```

`(define-minor-mode NAME "doc" [#:global G] [#:lighter L] [#:keymap K] [#:init-value V]
[#:after-hook FORM] BODY ...)`, Emacs's (decisions 0057, 0123). The core makes:

- the command `NAME`, with Emacs's argument: none toggles, a positive prefix argument (or
  argument) turns it on, zero or negative off;
- the setting `NAME`, a buffer's own unless the mode is global (`setq-local shout-mode #t`
  turns it on in the buffer);
- the hooks `NAME-hook` (with the buffer and whether it is on), then `NAME-on-hook` or
  `NAME-off-hook` (with the buffer);
- **the keymap** `NAME-map` (decision 0124): on wherever the mode is, above the major
  mode's and the buffer's keymaps, as Emacs's `minor-mode-map-alist` is above the local map,
  with a part for each input state that `evil-define-key` binds, the evil states' above
  evil's own keys and the major modes' parts for the states, below evil's leader: so a
  minor mode may bind `g j` in normal state, as evil's `(evil-define-key 'normal NAME-map
  ...)` does;
- an entry of `describe-mode`, and its lighter in the mode line after the major mode, as
  Emacs does (`Text Shout`, decision 0079); the setting `mode-line-collapse-minor-modes`
  (Emacs 30's) hides lighters: `#t` all of them, or a list of modes, `'(shout-mode
  auto-fill-mode)`, with one `…` standing for those hidden.

The keywords:

| Keyword | Means |
|---|---|
| `#:global G` | on or off everywhere at once |
| `#:lighter L` | what the mode line says while it is on |
| `#:keymap K` | the keymap: a keymap's name, or Emacs's list of bindings, `'(("C-c !" . upcase-word))`, bound in `NAME-map`; without it, `NAME-map` |
| `#:init-value V` | a global mode on from the start, its body not run; refused for a buffer's mode |
| `#:after-hook FORM` | runs after the hooks, each time |
| `#:variable` | not supported: the core keeps whether a mode is on (read it as `NAME`) |

**BODY runs as part of the command that turns the mode on or off** (decision 0123), as Emacs's
does: before the hooks, with the mode's buffer current (`buffer` is its id), in the
command's undo step. So it may edit, `setq-local`, add local hooks and run commands; the
mode's command is then `reversible`. It also runs when the setting turns the mode on (`(setq-local
shout-mode #t)`), and from a hook (`(add-hook 'text-mode-hook #'shout-mode)`).

A native package's mode (`Mode::new(...).layer("tally-mode-map")`) has the same layers and
names (decision 0124).

**Every mode is a function and a variable** (decision 0134), as in Emacs, whoever defined
it (the core, a native package, this file or another): `(auto-fill-mode 1)` turns it on,
`(auto-fill-mode 0)` or a negative number off, `(auto-fill-mode 'toggle)` toggles, and
`(auto-fill-mode)` or `nil` turns it on, as Emacs's mode functions called from Lisp do;
`auto-fill-mode` alone reads whether it is on in the current buffer. In a command or a hook
function the mode's command runs, in the undo step; in an init file while it loads the
mode's setting is set, as `setopt` sets it, so that `reload-init` turns the mode off again
once the init files no longer turn it on. A package's switch is a global mode of this kind:
`(envrc-global-mode 1)`, `(global-lsp-mode 1)`, `(remote-control-mode 1)` (decision
0135).

Two of the core's global modes: `evil-mode` (decision 0143), Vim's modal editing, on unless
the app was started with `--emacs`; `(evil-mode -1)` (or `(setopt evil-mode #f)`, the same) in an init
file turns it off, `(evil-mode 1)` on, and `M-x evil-mode` toggles it at run time. And
`transient-mark-mode` (decision 0141), on, as in Emacs.

**Files that change on disk** (FILES-0016) are Emacs's auto-revert, on by default:
`global-auto-revert-mode` reverts every buffer that visits a file when the file changes and
the buffer has no unsaved changes, as one undo step (source `disk`), keeping point;
`(global-auto-revert-mode -1)` turns it off, and `auto-revert-mode` (lighter ` ARev`) turns it
on for one buffer whatever the global mode says. A buffer with unsaved changes is kept, its
mode line says `changed on disk`, and the first edit asks `NAME changed on disk; really edit
the buffer? (y, n, r)`; a save over a changed file asks `Save anyway?`; a deleted file's
buffer says `deleted` and the next save writes it again. The settings:

```racket
(setopt auto-revert-interval 2)                    ; seconds between looks; 1 unless set
(setopt global-auto-revert-non-file-buffers #t)    ; dired buffers too (off, as in Emacs)
```

Buffers a package keeps in step itself (helia's synced notes), pages, terminals and PDFs are
left alone.

Auto-saving (FILES-0018) is Emacs's: a buffer with changes not saved to its file is written to
`~/Library/Application Support/edom/auto-save/` after a pause or a number of keys, and its
data is offered back after a crash with `recover-file`, `recover-this-file` and
`recover-session`; `do-auto-save` auto-saves now. The settings:

```racket
(setopt auto-save-default #f)    ; no auto-saving (#t unless set)
(setopt auto-save-timeout 10)    ; seconds without input before it; 30 unless set, 0 never
(setopt auto-save-interval 100)  ; keys between auto-saves; 300 unless set, 0 never
```

The session's own commands (FILES-0017, SHELL-0002, SHELL-0003): `session-restore` and
`session-restore-workspace` (in safe mode), `session-forget-unrestored`,
`resume-automatic-saving` (after an internal error paused saving) and
`save-buffers-restart-edom`.

### Major modes

```racket
(define-derived-mode toy-mode text-mode "Toy"
  "A mode for toys."
  (insert "[toy]"))
(keymap-set toy-mode-map "C-c y" toy-hello)
(evil-define-key 'normal toy-mode-map "q" quit-window)
(add-to-list 'auto-mode-alist '("\\.toy\\'" . toy-mode))
```

- `(define-derived-mode NAME PARENT ["Name"] "doc" [#:lighter "Name"] [#:keymap MAP] BODY ...)`
  (decision 0061). The string before the docstring is the mode line's name, as Emacs writes
  it; with one string it is the docstring, and the name is `#:lighter` or NAME made readable
  (`Toy`). `PARENT` is a major mode or `#f`.
- A buffer has one major mode. It brings its parents': their layers are on in the buffer
  (Emacs's keymap parents), the nearest language in the chain highlights and indents it, and
  turning a buffer to it runs each parent's hook, the farthest first, then `NAME-hook`, then
  `after-change-major-mode-hook`, each with the buffer.
- `BODY` runs as part of turning a buffer to the mode (decision 0078): inside the command
  that did (the mode's command, `find-file` for a file `auto-mode-alist` maps), in the buffer
  (`with-current-buffer`, `buffer` bound to its id), after the bodies of the Lisp modes it
  derives from and before any hook. So it may `setq-local`, edit, add local hooks and run
  commands, as Emacs's body does; its edits are the command's undo step. The mode's command
  is then `reversible`. A buffer given its mode outside a command (a file opened from
  outside edom) runs the bodies as a command of their own, `run-mode-body`.
- The command `NAME` turns the current buffer to the mode. `major-mode` is the current
  buffer's mode, a symbol, and `(derived-mode-p 'text-mode 'prog-mode)` the first mode given
  it is or derives from.
- edom's modes are parents to name: `fundamental-mode`, `text-mode`, `prog-mode`, and one per
  language edom highlights, under Emacs's names: `rust-mode`, `nix-mode`, `agda2-mode`,
  `lean4-mode`, `typst-ts-mode`, `latex-mode`, `emacs-lisp-mode`, `markdown-mode`,
  `racket-mode`, `scheme-mode`, `toml-ts-mode`, `json-ts-mode`, `sh-mode`, `python-mode`,
  `yaml-ts-mode`, `js-ts-mode`, `typescript-ts-mode`, `tsx-ts-mode`, `go-ts-mode`,
  `c-ts-mode`, `c++-ts-mode`, `html-ts-mode`, `css-ts-mode`, `lua-ts-mode`, `lamd-ts-mode`
  (LambekD, SYN-0010), `antt-ts-mode` (AnTT, SYN-0012). The tree-sitter
  modes of JavaScript, C, C++, HTML and CSS derive from `js-mode`, `c-mode`, `c++-mode`,
  `html-mode` and `css-mode` (from `prog-mode`), as Emacs 30's are `derived-mode-p` of those,
  so a hook or a server named by either reaches them; files get the tree-sitter mode.
  `zig-mode` (`.zig`) and `haskell-mode` (`.hs`) have no grammar and so no colours, and are
  there for their servers. `org-mode` (from `text-mode`) for `.org` and `text-mode` for `.txt`. A
  literate Agda file (`.lagda.md`, `.lagda.tex`, ...) is in `agda2-mode`, highlighted as its
  text's language. The helia package adds `helia-mode` (from `typst-ts-mode`).
- **Buffers edom makes of a kind have modes too** (decision 0085), so their hooks and
  `derived-mode-p` work: `vterm-mode` for terminals (from `fundamental-mode`, as Emacs's),
  and, from `special-mode`, `xwidget-webkit-mode` for web pages, `eww-mode` for pages edom
  renders, `pdf-view-mode`, `image-mode`, `help-mode` (`*Help*`, `*Faces*`), `messages-buffer-mode`,
  `Custom-mode` (`*Settings*`), `undo-tree-visualizer-mode`, `tabulated-list-mode` and its
  `package-menu-mode` and `bookmark-bmenu-mode`; the dired package's `dired-mode`; the
  agda package's `agda2-info-mode` (`*Agda information*`); and the version control views'
  (decision 0097), under magit's and majutsu's names, each from `magit-mode` or
  `majutsu-mode`, from `magit-section-mode`, from `special-mode`: `magit-status-mode`,
  `magit-log-mode`, `magit-diff-mode`, `magit-revision-mode` (from `magit-diff-mode`),
  `magit-stashes-mode`, `magit-blame-mode`, `magit-process-mode`, `majutsu-log-mode`,
  `majutsu-diff-mode`, `majutsu-op-log-mode`, `majutsu-op-diff-mode`,
  `majutsu-evolog-mode`. A commit or description message buffer is `text-mode`, as Emacs's
  is.
- **`special-mode`'s keys** (decision 0096), Emacs's `special-mode-map`: `q`
  `quit-window`, `g` `revert-buffer`, `SPC` and `S-SPC` (`DEL`) scroll, `<` and `>` the
  ends, `h` and `?` `describe-mode`; in evil's normal state, as evil-collection binds them,
  `q` and `g r`. Every mode derived from it has them, below its own keys. `revert-buffer`
  in a version control view reads it again, as `g` there does.
- **A mode's keymap for each input state** (decision 0096): a major mode's keymap is
  `NAME-map` unless `#:keymap` names another (decision 0125, as Emacs's
  `define-derived-mode` makes it), and with it a part for each of evil's states, on in the
  mode's buffers only in that state, which `(evil-define-key 'normal toy-mode-map ...)`
  binds. Those of evil's states are above evil's own keys and below its leader, so
  `(evil-define-key 'normal toy-mode-map "q" toy-quit)` wins over evil's own keys; the
  plain keymap is below evil's keys, as Emacs's mode maps are below evil's state maps. A
  minor mode's keymaps are above a major mode's (decision 0124).
- **Prose** (auto-fill, visual lines) is a buffer whose mode derives from `text-mode`; a
  mode of your own from `text-mode` is prose too.
- **`auto-mode-alist`** is a setting: pairs of an Emacs regular expression, matched against
  the file's whole path (its name with its directory, as Emacs does), and a mode, the first match winning. `add-to-list` adds a pair (a pair is
  sent as a list of two). A file no pair matches gets its language's mode; edom's own mapping
  of names to languages is not in the list. Only init files set it while they load, as any
  setting.
- A package's modes go when it is disabled, the Lisp's at `reload-init`; a buffer whose mode
  goes has none until it gets another.

## The buffer and the tree

Emacs's names where it has one: `point`, `point-min`, `point-max`, `goto-char`, `insert`,
`delete-region`, `buffer-substring`, `char-after`, `char-before`, `get-text-property`,
`buffer-name`, `buffer-list`, `switch-to-buffer`, `kill-buffer`. Positions are 1-based
character positions, as Emacs's (decision 0130): the first character is at 1, `(point-max)`
is after the last, and a range from START to END holds the characters from START up to,
not including, END. `goto-char` keeps point in the buffer, as Emacs's does; the others say
`args out of range` for a position outside it. edom's own: `word-at` (the word at a
position, as `(START END TEXT)`), `scan-forward` and `scan-backward` (the first position
whose character a predicate is not true of), `create-buffer`, `command-buffer`.

```racket
(define-command first-word #:effect local "Go to the buffer's first word."
  (goto-char (point-min))
  (let ([w (word-at (point))])
    (when w (goto-char (first w)))))
```

Every buffer is a node of one tree (invariant 1). `node-kind`, `node-tag`, `node-role`,
`node-parent`, `node-children`, `node-attribute`, `node-text` read nodes; `elements-by-role`
and `elements-by-tag` find them in one query. Only the tree's edits end in `!`:
`node-insert!`, `node-remove!`, `node-move!`, `node-set-attribute!`. `set-buffer-position`
moves point to a `(node . offset)` position.

**Other buffers** (decision 0063). `(with-current-buffer BUFFER BODY ...)`, BUFFER an id or a
name, runs BODY with that buffer as the current buffer: the buffer API reads and edits it
without showing it, and a command BODY runs (`run-command`, `setq-local`) runs there, with
that buffer made current for it as Emacs's are (decision 0122). In a command, or a hook's
run, its edits join the undo step; outside one (a process callback) they are one batch.
`(save-excursion BODY ...)` puts point back afterwards, also when BODY

fails, where it was moved by the text inserted or deleted before it meanwhile (a marker, as in
Emacs); the point it puts back goes in the same batch as BODY's edits. Edits a command run with
`run-command` makes do not move it. There is no `set-buffer`.

**What a read costs** (decision 0064, docs/design/measurements.md). Edits are queued and sent in
batches; point is tracked locally; `char-after` and `buffer-substring` of up to 4,096
characters are answered from a piece of the text read once (4 KB around the place) and kept up
to date through the command's own edits. So scanning character by character costs a round trip
per 4 KB, not per character. A read of a longer range, or past the end, asks the core. Read
the whole buffer with one `buffer-substring` when a command needs all of it.

## The library

Emacs's functions for writing packages, with Emacs's names, arguments and meanings
(decision 0139). What reads or changes the editor goes through the core, and a file through
the runtime's guard, as everything else does.

### Numbers

`+ - * < > = min max abs` are as ever; `/` of integers truncates toward zero as Emacs's
does (`(/ 7 2)` is 3, `(/ 7 2.0)` 3.5); `%` is the remainder of integers, `mod` the modulus
(of floats too); `1+`, `1-`, `float`, `expt`, `sqrt`, `exp`, `log`, `random`; `floor`,
`ceiling`, `round` (halves to even) and `truncate` answer integers and take Emacs's
DIVISOR.

```racket
(list (/ 7 2) (% -7 2) (mod -7 2) (floor 7 2) (round 2.5) (1+ 41))   ; (3 -1 1 3 2 42)
```

### Lists, vectors, sequences and hash tables

`length`, `reverse`, `elt` and `sort` (`(sort SEQ PREDICATE)`, a new sorted sequence of the
same kind) take lists, vectors and strings; `nth`, `nthcdr`, `number-sequence`; vectors with
`vector`, `make-vector`, `aref`, `aset`, `vconcat`; seq.el's `seq-filter`, `seq-remove`,
`seq-map`, `seq-mapn`, `seq-reduce`, `seq-find`, `seq-some`, `seq-every-p`, `seq-uniq`,
`seq-take`, `seq-drop`, `seq-contains-p`, `seq-position`, `seq-count`, `seq-elt`,
`seq-length`, `seq-empty-p`. A predicate's nil is false. Hash tables are Emacs's:
`(make-hash-table :test 'equal)` (`eql` without), `gethash KEY TABLE [DEFAULT]`, `puthash KEY
VALUE TABLE`, `remhash`, `clrhash`, `maphash`, `hash-table-count`, `hash-table-keys`,
`hash-table-values`. Racket's `match` takes data apart (Emacs's `pcase` is not there).

```racket
(define seen (make-hash-table :test 'equal))
(define (count-word w) (puthash w (1+ (gethash w seen 0)) seen))
(define (top-words n)
  (seq-take (sort (hash-table-keys seen) (lambda (a b) (> (gethash a seen) (gethash b seen)))) n))
(match '(1 2 3) [(list a b c) (+ a b c)])
```

### Strings and regular expressions

`concat`, `split-string` (`STRING [SEPARATORS OMIT-NULLS TRIM]`), `string-to-number`,
`number-to-string`, `upcase`, `downcase`, `capitalize`, `string-empty-p`, `string-blank-p`,
`string-trim-left`, `string-trim-right`, `substring-no-properties`, `regexp-quote`, beside
Racket's `string-append`, `substring` and the others.

Regular expressions are Emacs's syntax (`\(...\)`, `\|`, `\b`, `[[:alpha:]]`, `\'`):
`(string-match REGEXP STRING [START])` answers where the match starts, or nil, and sets the
match data that `match-beginning`, `match-end`, `match-string N [STRING]` and `match-data`
read; `string-match-p` sets none; `(replace-regexp-in-string REGEXP REP STRING ...)`
replaces every match, `\&` and `\N` in REP standing for the match and group N.
`case-fold-search` (a setting, `#t` by default, a buffer's own with `setq-local`) folds case
in every search, as in Emacs. A command reads it once for each buffer it searches in, and
again after each command it runs (`setopt` and `setq-local` among them) and each prompt it
waits on, so a loop of `string-match` asks the core once.

```racket
(define (version-of text)
  (and (string-match "v\\([0-9]+\\)\\.\\([0-9]+\\)" text)
       (list (string-to-number (match-string 1 text)) (string-to-number (match-string 2 text)))))
(replace-regexp-in-string "\\([a-z]+\\)@" "<\\1>@" "me@example.org")   ; "<me>@example.org"
```

### Searching the buffer

`(re-search-forward REGEXP [BOUND NOERROR COUNT])`, `re-search-backward`, `search-forward`
and `search-backward` (a string, not a regexp) move point to the end of the match (its
start, backward) and set the match data, with Emacs's BOUND, NOERROR (nil signals `Search
failed`, `t` answers nil, anything else moves to BOUND and answers nil) and COUNT.
`(looking-at REGEXP)` asks whether the text after point matches, `looking-at-p` without the
match data, `(looking-back REGEXP [LIMIT])` whether a match ends at point. `(replace-match
NEWTEXT [FIXEDCASE LITERAL STRING SUBEXP])` replaces what the last match matched, in the
buffer or in STRING; without FIXEDCASE a match in capitals gives capitals, as Emacs's. The
core searches its own copy of the text, with Rust's regex engine: the buffer is never sent
to the Lisp. A regexp means there what it means in a string (`\w` is a letter, mark or
digit, not `_`), except that backreferences (`\1` in a regexp) are refused there and the
word boundaries (`\b`, `\<`, `\_<`, ...) are the engine's, which count `_` as a word
character. The match data is your code's own: a package's matches do not change it.

```racket
(define-command count-todos #:effect pure "Say how many TODOs the buffer has."
  (save-excursion
    (goto-char (point-min))
    (let loop ([n 0])
      (if (re-search-forward "\\bTODO\\b" nil t)
          (loop (1+ n))
          (message "%d TODOs" n)))))

(define-command tidy-spaces "Make every run of spaces one."
  (save-excursion
    (goto-char (point-min))
    (while (re-search-forward "  +" nil t)
      (replace-match " "))))
```

### Lines

`(forward-line [N])` (answers the lines it could not move), `line-beginning-position` and
`line-end-position` (`[N]`), `beginning-of-line`, `end-of-line`, `(line-number-at-pos
[POS])`, `(count-lines START END)`, `bolp`, `eolp`, `bobp`, `eobp`, counted as Emacs counts
them (a last line without a newline is a line).

```racket
(define-command duplicate-line-here "Copy this line below it."
  (let ([line (buffer-substring (line-beginning-position) (line-end-position))])
    (end-of-line)
    (insert "\n" line)))
```

### Text properties, faces and overlays

`(put-text-property START END PROP VALUE)`, `remove-text-properties`, `get-text-property`
and `(add-face-text-property START END FACE)` change the text's properties as part of the
command's edit, one undo step with it. A face is one the themes draw: Emacs's
`font-lock-keyword-face`, `font-lock-string-face`, `font-lock-comment-face`,
`font-lock-type-face`, `font-lock-function-name-face`, `font-lock-constant-face` (and the
others the syntax faces' docs name: `font-lock-doc-face`, `font-lock-builtin-face`, ...,
`spec/engine/faces-themes#R18`), the diff
faces `diff-added` and `diff-removed`, and the others `M-x list-faces-display` shows; edom
draws one face a character, so `add-face-text-property` puts FACE in place of the one there
was. An overlay's face may also be `error` or `warning`, drawn underlined.
`(make-overlay START END)` makes an overlay, a range that moves with the edits and is not
part of the text or the undo log; `(overlay-put OV 'face FACE)` and `'after-string` are
drawn, any other property kept for `overlay-get`; `move-overlay`, `delete-overlay`,
`overlay-start`, `overlay-end`.

`(defface FACE SPEC DOC)` defines a face as Emacs's does (decision 0149): SPEC is a list of
`(DISPLAY ATTRIBUTE VALUE ...)`, DISPLAY `t` for every theme or `((background dark))` and
`((background light))` for those (other conditions, such as `(class color)`, are taken as
true). The attributes are `:foreground` and `:background` (`"#rrggbb"`, or one of the theme's
colours by name: `"error"`, `"success"`, `"dim"`, `"keyword"`), `:inherit` (a face),
`:weight` (`bold`, `normal`) and `:slant` (`italic`, `normal`); others (`:underline`,
`:height`, `:family`, `:box`) are refused, since edom does not draw them. The face is drawn
wherever the `face` property or an overlay names it, and listed by `list-faces-display`.

```racket
(define-command mark-word "Draw the word at point as a keyword."
  (let ([w (word-at (point))])
    (when w (add-face-text-property (first w) (second w) 'font-lock-keyword-face))))

(defface my-todo '((((background dark)) :foreground "#f0c674")
                   (t :foreground "#8a6200" :weight bold))
  "TODO markers.")

(define-command flag-line #:effect local "Show this line in the warning face."
  (let ([o (make-overlay (line-beginning-position) (line-end-position))])
    (overlay-put o 'face 'warning)
    (overlay-put o 'after-string " <-")))
```

### Files and the environment

File names are strings, as Emacs's: `expand-file-name NAME [DIR]` (`~`, `.` and `..`),
`file-name-directory`, `file-name-nondirectory`, `file-name-extension`,
`file-name-sans-extension`, `file-name-as-directory`, `directory-file-name`,
`file-name-absolute-p`, `abbreviate-file-name`, and for files on other machines
`(file-remote-p FILE [IDENTIFICATION CONNECTED])` (the prefix `/ssh:me@devbox:`, or its
`method`, `user`, `host`, `localname` or `hop`; `nil` for a local name; it never connects)
and `(file-local-name FILE)` (spec/platform/remote-files.md §3.4). `file-exists-p`, `file-directory-p`,
`file-regular-p`, `file-readable-p`, `(directory-files DIR [FULL MATCH NOSORT])` and
`(insert-file-contents FILE)` (after point, point before the text) read the file system
as the code that asks: your init and commands what you may, a package only its own
directory and what you granted it, the guard asking you about the rest (guide 7).
`(with-temp-buffer BODY ...)` runs BODY with a new empty buffer current, the Lisp's own and
in no window, and its searches and lines work there as in any buffer; it has no text
properties and no undo. `(getenv NAME)` reads the environment; a package sees only the
variables its guard gives it (locale, time, paths and the terminal's).
`(fetch-url URL)` fetches an `http:` or `https:` page with `GET` through edom's core and
answers `(URL CONTENT-TYPE BODY)`: the URL after redirects, the `Content-Type` or `#f`,
and the body's bytes as a string of Latin-1 characters (at most 4 MiB). Your code may
fetch anything; a package only a host you granted it (`(net "api.example.com")`, or your
`always` when edom asks), every redirect checked too. It is a package's only way to the
network: its runtime has none of its own.

```racket
(define (todo-count file)
  (with-temp-buffer
    (insert-file-contents file)
    (let loop ([n 0])
      (if (re-search-forward "TODO" nil t) (loop (1+ n)) n))))
(define notes (directory-files (expand-file-name "~/notes") t "\\.org\\'"))
```

### Timers

`(run-with-timer SECS REPEAT FUNCTION ARGS ...)` calls FUNCTION with ARGS in SECS seconds,
and every REPEAT seconds after if REPEAT is a number; `(run-with-idle-timer SECS REPEAT
FUNCTION ARGS ...)` once you have typed nothing for SECS seconds, and with REPEAT each time
you are idle that long again; `cancel-timer` stops either. The core keeps the time: a timer
due runs as a hook's run does, with the current buffer current, its edits one undo step,
held to its time budget (`C-g` stops it). `reload-init` cancels every timer the old files
made; a disabled package's wait.

```racket
(define autosave-timer
  (run-with-idle-timer 30 t (lambda () (run-command 'save-some-buffers))))
(define-command stop-autosave #:effect local "Stop saving when idle."
  (cancel-timer autosave-timer))
```

## Processes

Emacs: `make-process`, `process-send-string`, `process-send-eof`, `kill-process`. There is
no `make-process`: `start-process` takes the program first and keyword arguments, not
Emacs's `(start-process NAME BUFFER PROGRAM &rest ARGS)`.

```racket
(define-command cat-hello #:effect external "Run cat and insert what it says."
  (define p (start-process "/bin/cat" #:lines? #t
                           #:on-output (lambda (stream line) (insert line "\n"))))
  (process-send-string p "hello\n")
  (process-send-eof p))
```

Running a program is `external`, and the program must be granted to the package. A
package that is not yours (a fetched or guarded one, remote control's `eval`) runs it in your
environment: its `#:environment` may set only `LANG`, `LC_*`, `TERM`, `TZ`, `COLUMNS`,
`LINES` and `NO_COLOR`, and the program is looked up on your `PATH` (SEC-0110).

### Builds, errors and a document's files

Emacs: `compilation-start`, `next-error`, `compilation-mode`, `hack-local-variables`,
`buffer-file-name`, `find-file-noselect`, `project-current`, `display-buffer` (decision
0191). A build runs as a job of edom's: nothing waits for it, and its end calls a function.

```racket
(define-command build-it #:effect external "Run make here, then list its errors."
  (compilation-start "make" '("-k") #:name "*make*" #:directory (project-root (project-current))
                     #:code-from (project-root (project-current)) #:timeout 600
                     #:on-exit (lambda (end)
                                 (next-error-set-locations (my-errors))   ; ((FILE LINE 'error MSG) ...)
                                 (message "make: exit %s" (plist-get end ':code)))))
(define-derived-mode my-errors-mode compilation-mode "Errors" "My build's errors.")
(pop-to-buffer (next-error-list-buffer "*errors*" 'my-errors-mode '(("a.c:3: oops" 0))))
(cdr (assoc 'TeX-master (file-local-variables-alist)))   ; what the file says of itself
```

- `compilation-start PROGRAM ARGS` takes `#:name` (the buffer, `*compilation*`), `#:directory`,
  `#:code-from` (a directory you must trust), `#:timeout`, `#:cap`, `#:progress`, `#:show?`,
  `#:streams` and `#:on-exit`, called with `(:code N :timed-out B :cancelled B :failed MSG
  :not-found B)`; `compilation-kill` stops it, `compilation-show` makes its buffer,
  `compilation-output` is what it printed, with no buffer made. A
  package's program must be one it was granted.
- `next-error-set-locations` makes a list `M-g n` goes through (only its errors when it has
  any); `next-error-next-location`, `next-error-goto-location`, `next-error-locations-p`.
  A list buffer's mode derives from `compilation-mode`, whose `RET` (`compile-goto-error`)
  visits the line's location.
- `buffer-file-name`, `buffer-modified-p`, `get-file-buffer`, `find-file-noselect`,
  `file-truename`, `project-current` and `project-root`, `executable-find` (a program on
  exec-path, the buffer's project environment's first; finding is not running it),
  `trusted-or-ask DIR REASON [WHAT]` (never asked of a package that your init names in
  `trusted-code-packages`, whose programs may run a project's code anywhere:
  `(setopt trusted-code-packages '("edom-lamd"))`),
  `display-buffer` (with `#:beside BUFFER`, at the right of that buffer's window, in its
  workspace) and `pop-to-buffer`, `pdf-sync-forward`, `string-search`, `plist-get`;
  `define-function` takes `&optional` and `&rest`. The hook `after-load-functions` runs
  with a package's name once `use-package` has loaded it.

## Language servers and grammars

Emacs: `eglot-server-programs`, `eglot-alternatives`, `treesit-language-source-alist`.

```racket
;; A server of your own goes in front: the first entry whose modes match wins.
(add-to-list 'edom-lsp-server-programs '(python-mode "basedpyright-langserver" "--stdio"))
;; Several modes, a language id of eglot's kind, and command lines tried in order.
(add-to-list 'edom-lsp-server-programs
             '(((tsx-ts-mode :language-id "typescriptreact") typescript-ts-mode)
               ("vtsls" "--stdio") ("typescript-language-server" "--stdio")))
;; Or the whole list.
(setopt edom-lsp-server-programs '((rust-mode "rust-analyzer") (go-ts-mode "gopls")))
```

- **`edom-lsp-server-programs`** (the `lsp` package's; LSP-0011) is a list of `(MODES . CONTACT)`
  in eglot's shape. MODES is a mode, or a list of modes, each of which may be `(MODE
  :language-id "id")`. CONTACT is a command line, `("gopls")` or `("clangd"
  "--background-index")`, or one or more command lines to try in order (what eglot writes
  with `eglot-alternatives`): the first whose program is found runs. Function contacts and
  eglot's `:initializationOptions` are not taken.
- A buffer gets the server of the first entry with a mode that its major mode is or derives
  from (`c-mode` serves `c-ts-mode` buffers), the first time it is current and visits a file,
  in a directory you trust. One server runs per language and project root; the root is the
  nearest directory with the server's marker (`Cargo.toml` for rust-analyzer, `go.mod` for
  gopls, `tsconfig.json` or `package.json` for typescript-language-server,
  `compile_commands.json` for clangd, `pyproject.toml` for Python's), else the project. The
  document's language id is the entry's `:language-id`, else LSP's name for the mode
  (`typescriptreact` for `tsx-ts-mode`, `cpp` for `c++-ts-mode`), else the mode's name
  without `-ts-mode` or `-mode`.
- Its default (`C-h v edom-lsp-server-programs`): `helia lsp` for `helia-mode`, tinymist then
  typst-lsp, `lake serve` for Lean 4, rust-analyzer, nil for Nix,
  typescript-language-server for JavaScript, TypeScript and TSX, gopls, clangd for C and
  C++, pyright-langserver then pylsp for Python, vscode-html-, vscode-css- and
  vscode-json-language-server, lua-language-server, zls and
  haskell-language-server-wrapper. The list is kept short on purpose; a server not on
  `PATH` is said once per language and not tried again.
- **Only you set it.** Its programs are what the `lsp` package may run (decision 0101), so a
  fetched package's `setopt` of it is refused; `setopt` and `add-to-list` in your init files
  and `M-x customize-set-variable` set it. A new value serves buffers not served yet; a
  running server keeps running until `M-x lsp-restart`.
- **`edom-lsp-idle-server-timeout`** (seconds, default 600): once more than 8 language servers
  run, one that has served no buffer for this long is stopped, the longest idle first, and
  said in `*Messages*`; visiting a file it served starts it again. `0` keeps every server
  until `M-x lsp-stop` or quitting: `(setopt edom-lsp-idle-server-timeout 0)`.
- **Grammars are compiled in.** Highlighting is a tree-sitter grammar and its highlight
  query, both built into edom: there is no `treesit-install-language-grammar` and no grammar
  loaded at run time, since loading a parser's shared library takes `unsafe` code outside the
  three modules allowed it (SYN-0007). To add a language to edom itself: add its grammar's
  crate (MIT or Apache-2.0, on crates.io) to `syntax/Cargo.toml`; add a `Language` with its
  name, file extensions, grammar and highlight query to `syntax/src/language.rs` (the crate's
  own query, or one written for edom in `syntax/queries/`, never helix's); give it a major
  mode under Emacs's name in `core/src/major_mode.rs`; add a highlight fixture to
  `syntax/src/tests.rs` and a row to `docs/design/decisions/syntax.md`. Until then a mode of
  your own gives a file a language server without colours:

  ```racket
  (define-derived-mode gleam-mode prog-mode "Gleam" "Gleam files.")
  (add-to-list 'auto-mode-alist '("\\.gleam\\'" . gleam-mode))
  (add-to-list 'edom-lsp-server-programs '(gleam-mode "gleam" "lsp"))
  ```

## Writing a Lisp package

1. Make a file, `my-notes.rkt`, starting `#lang control`, and declare it with
   `define-package` as its first form.
2. Define its settings with `define-setting` (they are `my-notes-NAME`), its commands with
   `define-command` and an effect class each, its modes with `define-minor-mode`, its hooks
   with `add-hook`, and its keys with `keymap-set`, `define-keys` and `leader`.
3. Load it from the init file, or as a `--package` file. Configure it from the init with
   `(setopt my-notes-NAME VALUE)`, which may come before it loads.

```racket
#lang control
(define-package my-notes #:version "0.1" #:description "Today's heading")

(define-setting heading-format "* %s" "How a day's heading is written." #:type string)

(define-command (insert-heading day) #:interactive "sDay: "
  "Insert the heading of DAY, read when a key runs it."
  (insert (format heading-format day) "\n"))

(leader "n d" insert-heading "A day's heading")
```

## Packages

Emacs: `use-package` with `:vc`, `:load-path`, `:pin`, `:commands`, `:mode`, `:hook`,
`:bind`, `:bind*`, `:bind-keymap`, `:after`, `:init`, `:config`, `:custom`, `:demand`,
`:defer`, `:disabled`; `package-install`,
`package-update`, `package-delete`, `package-autoremove`. Neovim: lazy.nvim's specs,
`dependencies` and `lazy-lock.json`.

One form, in the init file, for every package: one fetched from git, one in a local
directory, or one edom has.

```racket
(use-package foo
  #:source "github:someone/foo"   ; or gitlab:, codeberg:, sourcehut:~me/foo, an https:// or
                                  ; ssh:// URL, git@host:path, or the absolute path of a repository
  #:pin "v1.2"                    ; a tag, a branch or a commit; the default branch without one
  #:grants (network (process "git"))  ; what it may use, below
  #:commands (foo-do)             ; load it when one of these first runs
  #:modes (foo-mode)
  #:mode ("\\.foo\\'" . foo-mode)   ; auto-mode-alist; opening such a file loads it
  #:hook (prog-mode (text-mode . foo-other))   ; prog-mode-hook runs foo-mode, text-mode-hook foo-other
  #:bind (("C-c f" . foo-do)      ; global keys; a key loads it
          :map foo-mode-map       ; a keymap the package makes: bound once it has loaded
          ("C-c k" . foo-kill)
          :map global-map
          ([remap kill-line] . foo-kill-line)   ; remap a command
          :prefix-map foo-prefix-map :prefix "C-c p" :menu-name "Foo"
          ("f" . foo-find))       ; C-c p f
  #:bind* (("C-c o" . foo-other)) ; in override-global-map, above every mode's keymap
  #:bind-keymap ("C-c P" . foo-command-map)   ; a keymap the package makes
  #:after (bar)                   ; or (:all bar baz), (:any bar (:all x y))
  #:custom (foo-level 3) (foo-style 'bright "Optional comment.")   ; setopt, each pair
  #:init (message "before foo loads")
  #:config (keymap-set global-map "C-c F" foo-fancy))   ; once foo is trusted and has loaded

(use-package mine #:load-path "~/src/mine" #:demand #t)   ; a local directory, at once
(use-package edom-helia #:custom (edom-helia-author "Me"))    ; edom's own
(use-package edom-envrc #:config (envrc-global-mode 1))  ; edom's own, its mode on
(use-package edom-jinx #:hook (text-mode . jinx-mode))     ; edom's own, on a hook
(use-package edom-magit #:disabled #t)
```

What happens, in order (decisions 0065, 0080 to 0084):

1. **Fetched**, once the init files have loaded, by the system's `git`, into
   `~/Library/Application Support/edom/packages/foo/COMMIT/` (never into the configuration
   directory). `packages.lock` beside it records the source, the pin, the commit and the
   content hash; while the source and pin stay as declared, every start uses that commit and
   checks that hash, so the init gives the same code on every machine that has the lock.
   `M-x package-update` resolves the pin anew (a branch moves; a tag or commit stays) and keeps
   the commit before, which `M-x package-rollback` goes back to. `M-x package-install` makes
   the checkout again (a checkout changed on disk is refused until then), `package-delete`
   removes the package, `package-autoremove` the ones the init no longer declares and no
   declared package needs.
   - Each run of git may take `package-fetch-timeout` seconds (120); past it git is stopped
     and the fetch fails, saying which step took too long. Each step shows in the echo area
     as it starts ("Package foo: cloning github:someone/foo..."), in `list-packages` and in
     the mode line; `M-x progress-cancel` stops a fetch, as `C-g` does right after the
     command that started it (decision 0102).
   - A failed `package-update` or `package-rollback` leaves the package as it was, loaded,
     at the commit the lock still records; the echo area says why and where it stays.
   - `#:load-path` reads a local directory as it is, with no git and no lock. Its content
     hash is computed at every start and at `package-update`; the trust is in that hash, so
     an edit is asked about again. It has no versions to roll back to. Like every package
     that is not your own code, it runs in the sandbox, its files copied there; if you
     approve its content with `approve-library` (the directory), it runs as you instead,
     and its `#:config` may call its functions.
2. **Dependencies.** The package's own `define-package` names what it needs, read from its
   main file as text before any of it runs:

   ```racket
   (define-package foo #:version "1.2"
     #:depends (dired                                   ; a package edom has
                (bar "0.3")                             ; bar 0.3 or later
                (baz "1.0" #:source "github:x/baz" #:pin "v1.0")))  ; fetched if not declared
   ```

   A dependency the init declares is that declaration; one with a `#:source` it does not
   declare is fetched for it (and listed as "needed by foo"); one edom has must be enabled.
   An Elisp library's `Package-Requires:` names libraries; one elisp-lite has built in
   (`cl-lib`, `subr-x`, ...) needs nothing, one the init declares is that declaration, and
   any other is fetched from `package-recipes` (decision 0104) and asked about and loaded
   with it:

   ```racket
   (setopt package-recipes '(("dash" "github:magnars/dash.el")
                             ("s" "github:magnars/s.el" "1.13.0")))   ; NAME SOURCE [PIN]
   ```

   One in none of these is left to elisp-lite's loader, which says what is missing. Too old a version, one with nowhere to come from,
   and packages that need each other (`a -> b -> a`) are refused before anything is asked or
   loaded, saying which.
3. **Trusted** before any of it runs. edom asks: "Trust package foo from github:someone/foo
   at v1.2 = 46f9cab983af (sha256:1a2b3c4d5e6f), which asks to: run git; ask to reach the
   network, and the packages it needs: baz from github:x/baz at v1.0 = ... ?" One question
   lists the package and every dependency not trusted yet; `yes` keeps the trust in the
   grants file, `session` until edom quits; only a typed key answers. The trust is in each
   content hash: an update is asked about again, a rollback to content trusted before is
   not. `M-x package-trust` asks again after a no; `revoke-grant` takes trust back.
4. **Loaded** as a guarded package named `foo`, its own principal, its dependencies first:
   at once, or at the first use of what `#:commands`, `#:modes`, `#:hook` or `#:bind` names.
   - Until then each command and mode is a stub (keys may be bound to it); the first run
     loads the package and then runs the real command. If you have run another command
     meanwhile (a slow fetch, say), it is not run late: the echo area says "foo loaded; run
     foo-do again". Answering the trust question is not another command.
   - `#:hook` is use-package's: `HOOK` gets `-hook` unless it ends in `-hook` or
     `-functions`; a bare `HOOK` runs `NAME-mode` (`NAME` if it ends in `-mode`); `(HOOK .
     FN)` and `((H1 H2) . FN)` run `FN`, a command of the package. Each run of the hook runs
     it, in the hook's buffer, a mode turned on (as with a prefix argument of 1); the first
     loads the package. For a package edom has, the hook runs its command.
   - `#:mode` is use-package's `:mode`: `("REGEXP" . MODE)`, or a bare `"REGEXP"` for the
     package's own name, or a list of them, go first in `auto-mode-alist`, and each MODE
     loads the package as `#:modes` does. For a package edom has (no `#:source` or
     `#:load-path`) it only adds to `auto-mode-alist`.
   - `#:bind` binds in `global-map`, `#:bind*` in `override-global-map` (precedence 150:
     above the modes' and buffers' keymaps, below evil's states). `:map KEYMAP` binds what
     follows in that keymap, by its name (`evil-normal-state-map`, or one the package makes,
     which is bound once it has loaded). `[remap CMD]` keys remap. bind-key's `:prefix-map
     MAP :prefix KEY [:menu-name NAME]` makes the keymap MAP and binds KEY to it; the keys
     after it, until the next `:map` or `:prefix-map`, bind in MAP. `:filter` and
     `:repeat-map` are not supported (decision 0100), and `#:bind` takes nothing else.
   - `#:bind-keymap` (`#:bind-keymap*` in override-global-map) binds a key to a keymap the
     package makes: typing it loads the package, and the keys typed meanwhile are read in
     the keymap once it has. `C-g` stops the wait; if the package is not trusted yet, the
     question comes first and the key is typed again after.
   - `#:after` holds a package that would load at once until what it names has loaded (a
     package of the store when the runtime says so; any other when it is enabled). A
     trigger still loads it, as an autoload does in Emacs.
   - `#:custom (NAME VALUE ["comment"]) ...` is use-package's: each pair, one paren level
     deep, is a `setopt` of the setting as named (`foo-level`), at this form's line.
   - `#:demand #t` loads it at once though `#:commands`, `#:hook` or `#:bind` name what
     would load it later; `#:defer #t` loads it only by those, never at once (decision 0137).
   - `#:init` runs where the form is, as the init file. `#:config` runs as the init file
     once the package has loaded (for edom's own packages, at once); its errors are said in
     the echo area and do not undo the load. `#:disabled #t` runs neither.
   - A keyword use-package does not take is a syntax error that lists those it does: the
     ones above and `#:source`, `#:load-path`, `#:pin`, `#:main`, `#:grants`. Emacs's
     `:keyword` spelling is refused, saying how edom writes it.
   - The runtime checks every file it reads against the digest you trusted, a
     `#lang control` module as Racket reads it and an Elisp file as elisp-lite's loader
     reads it, before it runs.

`#:grants` says what it may have, and nothing else is ever granted to it:

| Written | Means |
|---|---|
| `network`, `processes`, `files` | it may ask; you answer each request (`no`, `once`, `always`) |
| `(net "api.example.com")`, `(process "git")`, `(file "~/notes")` | given with the trust |
| `(process "git" #:args ("status" ...))` | `git` with these arguments only: a string exactly, `_` any one, `...` any further (last) |
| `(command "my-command")` | it may run your Lisp command `my-command` (`commands`: it may ask for any) |

A kind not declared is refused without a question, whatever was granted before. A
program's question says what the program can do: "git can run any program as you." A
grant that names arguments does not change that for such a program, and its question says
"Even so". Your own code holds every program, with no grant (principals R83).

Your own Lisp commands run with your rights, so a package runs one (with `run-command`, or
by a hook of yours it reaches) only when you allowed it: `(command "NAME")` in its
`#:grants`, or your `always` when edom asks the first time it tries. A command that
evaluates code it is given is never run for a package. Your keys run your commands as
before. What your command's code leaves behind when a package ran it (a timer, a hook
function, a process's callbacks, a thread) keeps acting for that package, and is held to
what both may do.

A package with a power (a program, a directory, a host or a site's pages, granted or named
in `#:grants`) runs in a sandboxed process of its own, started when it first loads (about
140 MiB and a fraction of a second); packages without one share a process. The setting
`sandbox-max-runtimes` (default 4) caps how many such processes run at once: one more waits
to load, and says so, until one ends or you raise it. A package you grant a power while it
shares a process cannot use it until it next loads (`restart-lisp`, `reload-init` or the
next start), which the echo area says; the packages it needs load in its process too.
`list-packages` shows each fetched package's source, commit, content hash, trust, state,
grants, what loads it, `#:after`, and the packages it needs and that need it; marginalia
annotates them in package prompts. `package-disable`
sets its commands, keys, settings, hooks and modes aside, as for any package.

### Publishing a package

A repository with `NAME.rkt` (or `main.rkt`, or `#:main "other.rkt"`) at its root, written as
under Writing a Lisp package. Its `define-package` gives the version and description shown;
its name in edom is the one the user declares. Its `#:depends` (with versions, and a
`#:source` for each package users should not have to declare) is read as text, so the
version and the list must be literal. Its settings are `NAME-SETTING`. It may
`(require "lib/x.rkt")` files of its own; it reads and writes files only in its own
directory, reaches no network and runs no program unless declared and granted. Not allowed:
symbolic links, more than 10,000 files or 64 MB. Tag releases, so that users can pin them;
say in the README what to put in `#:grants`. An Elisp library (`NAME.el`) is loaded by
elisp-lite as `elisp-package` does.
