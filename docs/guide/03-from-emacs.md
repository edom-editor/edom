# Coming from Emacs

edom takes Emacs's model (buffers, commands with names, keymaps, hooks, modes, a Lisp to
change all of it) and Emacs's names for them. Much of what you know carries over as it is:
`M-x`, `C-x C-f`, `C-h k`, `*scratch*`, `*Messages*`, `describe-variable`, `use-package`,
`advice-add`, `with-current-buffer`. What differs is on purpose, and this page says what and
why, translates an `init.el`, and shows how to run an Elisp library.

## What is different, and why

### The configuration is not Elisp

`~/.edom/init.rkt` is written in edom's control Lisp (`#lang control`), a small language on
Racket that uses Emacs's names (decision 0060). Its surface is closed: the editor's API and a
fixed part of Racket, nothing else. Settings have types and are checked when set; commands
declare what they may do. Where it has Emacs's names, it has Emacs's meanings: positions
count from 1, `format` and `message` take `%s` and `%d`, `nil` is `'()` and is false as `#f`
is, and every mode is a function. What is Racket is its syntax: `define`, `let` with
brackets, `#t` and `#f`, `#:keywords` for edom's own forms.

### Elisp is for running Emacs libraries

edom has no general Emacs compatibility (decision 0016). Its Elisp front end, elisp-lite,
implements the documented interface of the Emacs Lisp Reference Manual, enough to load
libraries such as s.el and dash.el unmodified and run their commands. A package that depends
on Emacs's internals (bytecode, redisplay, byte offsets, GC timing) is out of scope. The large
packages are written again for edom from their documented behaviour instead: magit, majutsu,
eglot, dired, vertico, consult, marginalia, embark, which-key, evil and its companions are
native.

### One tree, one undo, one keymap

Every buffer and web page is a node of one tree the core owns. Every change to a buffer,
whoever makes it (a key, the control Lisp, Elisp), is a transaction in one log, so one `undo`
undoes any of them in order, and whatever a command did is one undo step. A live web page is
the exception: the page owns its document, and the tree's copy of it follows the page outside
the log. Every key resolves
through the same layers to a named command, so `C-h k` always answers what a key does and
which file and line bound it. The layers stack as Emacs's keymaps do: evil's state maps,
then the minor modes' keymaps, the major mode's, and the global map; there is no
`overriding-local-map` to get around.

### Commands have effect classes

A command is `pure`, `local`, `reversible` or `external`, and may run only commands of its
class or below. Advice cannot make a command do more than its class allows. A keyboard macro
asks once per playback before a step runs an `external` one (docs/spec/input/kmacro.md
R60); agents are meant to ask too, which is not enforced yet.

### Code runs under grants

Your init files run with your rights, but even they start a program only once you have granted
it. A package fetched with `use-package` runs only after you trust its content hash, and is
held to the grants it declared. A tool that would run a project's code (a language server,
direnv, jj and git, Agda) asks first whether you trust that directory. Guide 7 has the whole
model.

### Input never waits for Lisp

The core draws and handles keys in Rust; Lisp runs beside it, with a time budget for each
command. A command that asks something in the minibuffer waits for the answer alone: other
keys and commands go on meanwhile.

### Smaller differences

- A hook function runs once the command that ran the hook has finished, not inside it, since
  no key waits for Lisp: what it edits is an undo step of its own, and `kill-buffer-hook`'s
  functions run when the buffer has gone. Otherwise hooks are Emacs's: the hook's buffer is
  current, a function may edit, `setq-local` and run commands, and a mode's body (minor or
  major) runs inside the command that turned the mode on.
- The region is Emacs's: the text between point and the mark, with `transient-mark-mode`
  on. With evil on it is evil's visual selection, and the Emacs region exists in insert
  state; `region-beginning`, `C-w` and the renderers see whichever there is.
- `global-auto-revert-mode` is on by default (Emacs's is off): a buffer whose file another
  program changes follows it when it has no unsaved changes, as one undo step, and asks
  Emacs's `(y, n, r)` question at the first edit when it has some. `(global-auto-revert-mode
  -1)` in `init.rkt` turns it off; `auto-revert-interval` is 1 second, not 5, since the
  files are looked at on a thread of their own.
- Keyboard macros are Emacs's: `C-x (` or `F3` records, `C-x )` or `F4` ends, `C-x e`
  plays (then `e` again), `C-x C-k` holds the ring, the counter (`F3` while recording),
  naming, binding and `C-x C-k e` to edit; `insert-kbd-macro` writes one into your init file
  as `(define-kbd-macro NAME "KEYS")`. evil's `q a` and `@a` (`3@a`, `@@`, `:%normal @a`)
  record and play the same macros. A playback is one undo step, `C-g` stops it, and a step
  that would act outside the buffer asks first (docs/spec/input/kmacro.md). `occur` is not
  there
  (`M-s l` lists the matching lines of the buffer). Not there at all: Org (only a mode for
  `.org` files), TRAMP, `M-x compile`, `M-x shell-command` (use a terminal), `apropos`,
  `describe-bindings`, and of the standard keys `M-h`, `M-k`, `C-x C-t` and `M-^`.

## Evil is a minor mode

evil is on by default, as a global minor mode: `M-x evil-mode` turns it off and on while
edom runs, and an init file chooses with one line:

```racket
(evil-mode -1)        ; or (setopt evil-mode #f): Emacs's keys only
```

`edom --emacs` starts with it off too; the init file has the last word. Turning it off makes
a visual selection the active region, and turning it on makes the region a visual selection.

## Emacs's keys

With evil off, edom has Emacs's keys for moving, killing and yanking, the mark and the
region, case, transposing, whitespace, paragraphs, sexps, comments and replacing, by
Emacs's names. The table is checked against edom (`core/tests/guide_keys.rs`);
[the key reference](../reference/keys.md) has every key.

| Key | Where | Command | What |
|---|---|---|---|
| `C-SPC` | `global` | `set-mark-command` | Set the mark and activate it; twice, deactivate it; `C-u C-SPC` goes back through the mark ring |
| `C-x C-x` | `global` | `exchange-point-and-mark` | Swap point and the mark |
| `C-x h` | `global` | `mark-whole-buffer` | The whole buffer is the region |
| `M-@` | `global` | `mark-word` | The mark after the next word, a word further each time |
| `C-w` | `global` | `kill-region` | Kill the region |
| `M-w` | `global` | `kill-ring-save` | Copy the region |
| `M-f` | `global` | `forward-word` | Over a word |
| `M-b` | `global` | `backward-word` | Back over a word |
| `M-d` | `global` | `kill-word` | Kill the next word; again, the word after it, in one kill |
| `M-DEL` | `global` | `backward-kill-word` | Kill the word before point |
| `M-u` | `global` | `upcase-word` | Upper-case the next word |
| `M-l` | `global` | `downcase-word` | Lower-case the next word |
| `M-c` | `global` | `capitalize-word` | Capitalize the next word |
| `C-x C-u` | `global` | `upcase-region` | Upper-case the region (not a disabled command, as in Emacs) |
| `C-x C-l` | `global` | `downcase-region` | Lower-case the region |
| `C-t` | `global` | `transpose-chars` | Swap the characters around point |
| `M-t` | `global` | `transpose-words` | Swap the words around point |
| `M-z` | `global` | `zap-to-char` | Kill up to and including a character read |
| `M-SPC` | `global` | `just-one-space` | One space around point |
| `M-\` | `global` | `delete-horizontal-space` | No space around point |
| `M-m` | `global` | `back-to-indentation` | To the line's first non-blank |
| `M-}` | `global` | `forward-paragraph` | To the end of the paragraph |
| `M-{` | `global` | `backward-paragraph` | To its start |
| `C-M-f` | `global` | `forward-sexp` | Over a balanced expression |
| `C-M-b` | `global` | `backward-sexp` | Back over one |
| `C-o` | `global` | `open-line` | A line break after point |
| `M-;` | `global` | `comment-dwim` | Comment the region's lines, or go to (or add) the line's comment |
| `M-q` | `global` | `fill-paragraph` | Fill the paragraph |
| `M-%` | `global` | `query-replace` | Replace, asking at each match: `y` or `SPC`, `n` or `DEL`, `!`, `.`, `q` or `RET` |
| `C-M-%` | `global` | `query-replace-regexp` | The same with a regular expression (`\&`, `\1` in the replacement) |

`M-x replace-string` and `M-x replace-regexp` replace without asking. `C-g` deactivates the
mark, and an edit does too.

The leader map (`SPC` with evil) is under `C-c SPC` without it: `C-c SPC f f` is `SPC f f`,
and a mode's localleader map (`SPC m`) is `C-c SPC m` (guide 4 has the settings). `C-c` and a
letter are yours: edom binds none, and its modes' keys are `C-c` and a control character
(`C-c C-t` a new terminal, `C-c C-f` a page's links).

## An init.el, translated

Each line of an `init.el` on the left, and what does the same in `~/.edom/init.rkt` on the
right.

| Emacs | edom |
|---|---|
| `(setq-default fill-column 90)` | `(setopt fill-column 90)` |
| `(set-face-attribute 'default nil :family "Menlo" :height 130)` | `(setopt font "Menlo")` and `(setopt font-size 13)` |
| `(load-theme 'modus-operandi t)` | `(setopt theme 'paper)` |
| `(global-display-line-numbers-mode 1)` | `(global-display-line-numbers-mode 1)` |
| `(add-to-list 'auto-mode-alist '("\\.notes\\'" . text-mode))` | `(add-to-list 'auto-mode-alist '("\\.notes\\'" . text-mode))` |
| `(keymap-global-set "C-c d" #'duplicate-line)` | `(keymap-set global-map "C-c d" duplicate-line)` |
| `(keymap-global-unset "C-z")` | `(keymap-unset global-map "C-z")` |
| `(evil-define-key 'normal 'global (kbd "g h") #'describe-key)` | `(keymap-set evil-normal-state-map "g h" describe-key)` |
| `(evil-define-key 'normal dired-mode-map "h" #'dired-up-directory)` | `(evil-define-key 'normal dired-mode-map "h" dired-up-directory)` |
| general's `(my-leader-def "o s" '(scratch-buffer :wk "Scratch"))` | `(leader "o s" scratch-buffer "Scratch")` |
| `(which-key-add-key-based-replacements "C-c n" "notes")` | `(keymap-label global-map "C-c n" "notes")` |
| `(defun greet (name) (interactive "sName: ") ...)` | `(define-command (greet name) #:interactive "sName: "` ... |
| `(defcustom tab-stop 4 "..." :type 'integer)` | `(define-setting tab-stop 4 "Columns between tab stops." #:type int)` |
| `(defvar notes-dir "~/notes" "...")` | `(define notes-dir "~/notes" "Where my notes are.")` |
| `(add-hook 'after-save-hook #'say-saved)` | `(add-hook 'after-save-hook #'say-saved)` |
| `(add-hook 'text-mode-hook #'jinx-mode)` | `(add-hook 'text-mode-hook #'jinx-mode)` |
| `(define-minor-mode tidy-mode "..." :lighter " Tidy" ...)` | `(define-minor-mode tidy-mode "Keep it tidy." #:lighter " Tidy"` ... |
| `(advice-add 'forward-char :around #'twice)` | `(advice-add 'forward-char :around twice)` |
| `(with-eval-after-load 'wgrep (message "..."))` | `(use-package edom-wgrep #:config (message "wgrep is ready"))` |
| `(require 'my-keys)` | `(require "keys.rkt")` |
| `M-x customize` | `M-x customize` (also `M-x list-settings`) |
| `M-x customize-set-variable` | `M-x customize-set-variable` (also `set-variable`): for this session |

Most of these keep Emacs's shape. The differences:

- `setopt` is the only way to set a setting, global or a package's (`edom-helia-author`); there is
  no `setq` of a setting, and no `custom-set-variables` block.
- Keys and commands are written bare (`duplicate-line`; `#'duplicate-line` means the same),
  and the keymap comes first, named as Emacs names it: `global-map`,
  `evil-normal-state-map`, `dired-mode-map`, `vterm-mode-map`. A mode's keys for one evil
  state are bound with `evil-define-key`, as in Emacs. `C-h m` names the keymaps on in a
  buffer.
- A command named in a hook runs as a command, in the hook's buffer, and a mode is turned
  on: `(add-hook 'text-mode-hook #'jinx-mode)` turns spell checking on in each buffer of
  text. `use-package`'s `#:hook` says the same, `(use-package edom-jinx #:hook (text-mode .
  jinx-mode))`, and loads a fetched package at the hook's first run.
- `define-minor-mode` takes Emacs's keywords (`#:global`, `#:lighter`, `#:keymap`,
  `#:init-value`, `#:after-hook`; not `:variable`) and runs its body in the command that
  toggles the mode, with the buffer current:

```racket
(define-minor-mode tidy-mode "Keep it tidy." #:lighter " Tidy"
  #:after-hook (message "tidy-mode is %s" (if tidy-mode "on" "off"))
  (setq-local fill-column (if tidy-mode 72 '())))
(evil-define-key 'normal tidy-mode-map "g =" fill-paragraph)
```
- A command is not a function with an `interactive` form but a definition of its own, with
  an effect class:

```racket
(define-command (greet name) #:interactive "sName: "
  "Greet NAME."
  (insert (format "Hello, %s" name)))
```

- A configuration's own helpers are ordinary Racket: `define`, `let`, `lambda`, `cond`.
  The hook function of the table is

```racket
(define (say-saved)
  (message "Saved %s" (buffer-name)))
(add-hook 'after-save-hook #'say-saved)
```


  and the advice is

```racket
(define (twice orig . args) (apply orig args) (apply orig args))
(advice-add 'forward-char :around twice)
```

Guide 2 goes through each of these forms, with a whole configuration.

## Running an Elisp library

`elisp-package` loads an Elisp library unmodified, as a package of its own. Its interactive
functions become commands, its `defcustom`s settings under their own names, and its own
`global-set-key` calls keys. A library's dependencies are loaded first, each as a package:
`require` finds a feature only among the libraries already loaded and in the library's own
directory.

The library runs as you, in your own Lisp, as it would in Emacs, once you have approved
its exact content. The first time your init loads it, edom asks "Run the Elisp library s
1.13.0 as you, with all your rights?", naming its file and the hash of its content, and
your init waits for your answer. Say `yes` and it loads; edom remembers the answer, and
asks again only if the file changes. Say `no` and it is not loaded; `M-x approve-library`
asks again, and `M-x list-approved-libraries` shows what you approved.

Here is a small library of your own on top of s.el (which is GPL; fetch it, do not copy it
into a repository you publish):

```elisp
;;; snake.el --- snake_case the word before point, with s.el  -*- lexical-binding: t -*-

;; Version: 0.1
;; Package-Requires: ((s "1.13.0"))

;;; Code:

(require 's)

(defcustom snake-upcase nil
  "Whether `snake-case-word' upcases the word too."
  :type 'boolean)

(defun snake-case-word ()
  "Replace the word before point with its snake_case form."
  (interactive)
  (let ((end (point)))
    (skip-chars-backward "[:alnum:]")
    (let* ((start (point))
           (snake (s-snake-case (buffer-substring-no-properties start end))))
      (delete-region start end)
      (insert (if snake-upcase (upcase snake) snake)))))

(provide 'snake)
;;; snake.el ends here
```

With both files in `~/.edom/elisp/`, the init file loads them, sets the option and binds the
command:

```racket
(elisp-package "elisp/s.el")         ; s.el first: snake.el requires it
(elisp-package "elisp/snake.el")
(setopt snake-upcase #f)
(keymap-set global-map "C-c _" snake-case-word)
```

A relative path is relative to the file that says it; `~/` is your home. What happens:

- The library runs as a guarded package: edom's guard lets it read files only in its own
  directory, reach no network and run no program unless you grant it. A guard's refusal is
  asked about in the minibuffer (`no`, `once`, `always`). The guard runs in the same process
  as edom's own Lisp and is not a sandbox: load only libraries you would trust with your
  account (guide 7).
- After loading, elisp-lite checks what each command calls. A command that reaches a
  function elisp-lite does not have is not registered, and the echo area says which and what
  is missing (`elisp/snake.el: snake-case-word not loaded, missing ...`), so it never fails
  halfway through.
- Each command's effect class comes from what it can reach: `local` at least, `reversible`
  if it can edit a buffer, `external` if it can change files or run edom's commands.
  `(declare (edom-effect CLASS))` in the function, or `#:effects` on `elisp-package`, says it
  outright.
- `C-h f snake-case-word` shows its docstring and source, as for any command, and its edits
  are transactions in the one undo log.

An Elisp library can also come from git with `use-package`: a repository with `NAME.el` at its
root, declared with `#:source`, is fetched, trusted and loaded the same way, and the
libraries its `Package-Requires:` names are fetched from `package-recipes` (guide 2).

`elisp-lite` covers what libraries of the s.el and dash.el kind need: the reader, the
special forms, `cl-lib` and `subr-x` in part, strings, lists, hash tables, regular
expressions, buffers and their text. It has no display or window functions, no processes,
no overlays, no timers and no bytecode. `lisp/elisp-lite/README.md` says what it has and
what it lacks.

## LaTeX, as AUCTeX and pdf-tools

The `edom-latex` package, written in the control Lisp, has AUCTeX's commands in
`latex-mode` buffers, on AUCTeX's keys, in every evil state; declare it from its repository
and say yes when edom asks to trust it (it runs latexmk and tectonic, and asks before it
reads or writes a project's files): `C-c C-c` (`TeX-command-master`) builds the document
with latexmk (`-pdf -synctex=1 -interaction=nonstopmode -file-line-error`, as
auctex-latexmk with `TeX-source-correlate-mode` does), `C-c C-v` (`TeX-view`) shows its PDF
in edom's PDF viewer in the other window with the PDF's cursor on point's line, `` C-c ` ``
(`TeX-next-error`) visits the errors, `C-c C-k` stops a build and `C-c C-l` shows its
output. The master file is the file's `TeX-master` local variable, a `% !TEX root`
comment, or found by `\documentclass`, as AUCTeX finds it. In the PDF, `g d` or a
Command-click goes back to the source line (pdf-tools' `pdf-sync-backward-search`), and the
PDF follows its file: whatever rewrites it (`C-c C-c`, `latexmk -pvc` in a terminal,
typst) is shown on the same page once it is written.

A build runs the project's code, so it runs only in a directory you trust (guide 7), and
never with `-shell-escape` unless you list the directory:

```racket
(use-package edom-latex
  #:source "~/edom-packages/edom-latex"                          ; or its git URL
  #:custom (edom-latex-engine 'xetex)                            ; AUCTeX's TeX-engine
           (edom-latex-shell-escape-directories '("~/thesis"))  ; minted needs it
  #:config (localleader LaTeX-mode-map "c" TeX-command-master "compile")
           (localleader LaTeX-mode-map "v" TeX-view "view"))
```

TeX comes from the project's environment when `envrc-global-mode` is on: a `flake.nix`
with `texlive.combined.scheme-medium` (or tectonic) and an `.envrc` of `use flake` is
enough; tectonic is run when latexmk is not found, or always with `(setopt
edom-latex-build-program 'tectonic)`.

Next: [writing a package in Lisp](05-lisp-package.md).
