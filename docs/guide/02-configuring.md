# Configuring edom

edom is configured in its control Lisp, a small language on Racket with Emacs's names:
`setopt`, `keymap-set`, `add-hook`, `define-minor-mode`, `use-package`. This page goes
through each, and ends with a whole configuration to start from. The reference is
[`docs/reference/lisp-api.md`](../reference/lisp-api.md).

## Where the configuration lives

edom reads `~/.edom/init.rkt` at every start, after its own Lisp. If there is none it reads
`~/Library/Application Support/edom/init.rkt`. The init file may `require` files beside it,
so a configuration can be split up as `~/.emacs.d/` often is:

```text
~/.edom/
  init.rkt         loaded at every start; requires the others
  keys.rkt
  commands.rkt
```

Values you would rather not publish with your configuration (an address, a server's URL)
can go in a file of their own that the repository ignores, with an example beside it that
it keeps:

```racket
;; init.rkt
(load "private.rkt" t)     ; t: no error when there is no private.rkt

;; private.example.rkt, pushed: copy it to private.rkt and fill it in
#lang control
(setopt edom-bookmark-sync-url "https://dav.example/bookmarks.xbel")
```

Settings the init file makes before the `load` are its defaults; `private.rkt` sets what it
sets over them. Without the file the configuration runs on the defaults. (Its values are
ordinary settings, which every package can read: a password still goes in the secret store.)

`~/.edom` may be a symbolic link, for instance into a repository of dotfiles; edom follows it.
Before loading anything, edom checks every `.rkt` file in the directory and every directory
from it up to your home: each must be yours (or root's) and not writable by the group or
others. If one fails, none of the configuration is loaded, edom starts with its own defaults,
and `*Messages*` says why. edom also keeps a digest of the files and says in `*Messages*`
which of them changed since the last start, so a change you did not make gets noticed.

An error in a file is said in `*Messages*` with the file and the line, as `init failed:
keys.rkt:12: ...`. What loaded before it stays, and edom's own keys keep working.

`M-x reload-init` loads the configuration again. It restarts the Lisp runtime, puts every
key and setting back as edom has them, and loads the files afresh, so a line you deleted is
gone after it, not just a line you changed. It takes about half a second, and stops
programs the Lisp had started.

You can also evaluate Lisp in place. In a `#lang control` file, `C-x C-e` evaluates the form
before point, `M-x eval-buffer` the whole buffer and `M-x eval-region` the selection, each as
an init file would. `M-:` reads a form in the minibuffer and says its value.

## The language

A file starts with `#lang control`. It is Racket's syntax (`define`, `let`, `if`, `cond`,
`lambda`, `#t` and `#f` for true and false, `'(a b)` for a list) with a fixed set of names:
the editor's API, and a selection of Racket's functions for strings, lists and arithmetic.
`require` takes only `.rkt` files next to the one requiring. Nothing else of Racket is
reachable, so a configuration cannot load arbitrary libraries; the list is the `provide` form
at the top of `lisp/control/main.rkt`.

## Settings

A setting is a typed value the core keeps: edom's own (`font`, `fill-column`, `theme`,
`candidate-rows`), a package's (`edom-helia-author`, named `PACKAGE-NAME` as Emacs names a
package's options), or one you define.
`setopt` sets one. It checks the value against the setting's type, records the file and line,
and works before the package that owns the setting has loaded.

```racket
(setopt candidate-rows 12)
(setopt edom-helia-author "Ada")          ; a package's setting, PACKAGE-NAME
```

Lists take room at the bottom, as in Emacs, and move the windows up. They can go over the
windows instead, which then stay in place:

```racket
(setopt prompt-placement "center")       ; or "above", "top", "side"; "bottom" by default
(setopt preview-placement "center")      ; the workspaces or buffers after a step to another
(setopt which-key-placement "above")     ; the keys that can come next
(setopt workspace-preview "strip")       ; the workspaces always at the top; or "row", "list", "none"
```

Over a web page or a PDF nothing can be drawn, so there they stay at the bottom.

`C-h v` describes a setting: its type, value, default, where it was set and what it is for.
`M-x list-settings` lists them all. When `reload-init` finds that the init files no longer set
a setting, it puts it back to its default.

Some settings may have a value of their own in a buffer. `setq-local` sets that value, in a
command or a hook function (an init file has no buffer of its own):

```racket
(define-command narrow-fill #:effect local
  "Fill at 60 columns in this buffer only."
  (setq-local fill-column 60))
```

`define-setting` makes a setting of your own. Its name, used as a variable, reads its value
from the core each time, so a change with `setopt` or `list-settings` takes effect at once:

```racket
(define-setting greeting "Hello" "What greet inserts." #:type string)

(define-command greet
  "Insert the greeting."
  (insert greeting))
```

The types are `bool`, `int`, `number`, `string`, `path`, `size` (rows or a percentage),
`value` (anything), `(choice a b ...)`, `(list-of TYPE)` and `(or TYPE ...)`.

A plain `define` with a docstring is a variable of the Lisp. It is not a setting: only the
Lisp sees it, but `C-h v` describes it too.

```racket
(define my-name "Ada" "The name sign inserts.")
```

## Keys

Every key form takes the keymap first, then the key, then the command, as Emacs's `(keymap-set
KEYMAP KEY DEFINITION)`. Keys are written as Emacs writes them (`"C-c d"`, `"M-<f5>"`,
`"s-["`). A command is written by its name, which need not be defined yet.

```racket
(keymap-set global-map "C-c d" duplicate-line)
(keymap-set global-map "C-x C-b" switch-to-buffer)
(keymap-unset global-map "C-x C-z")                 ; give C-x C-z back to what is under it
```

A keymap is on in some places, and is named by Emacs's symbol for it: `global-map`
(everywhere, in every evil state that does not bind the key), evil's
`evil-normal-state-map`, `evil-visual-state-map`, `evil-insert-state-map` and
`evil-motion-state-map` (normal, visual and operator), and each mode's `NAME-mode-map`:
`dired-mode-map`, `vterm-mode-map` (terminals), `xwidget-webkit-mode-map` (web pages). A
mode's keymap has a part for each of evil's states, which `evil-define-key` binds; the
leader (what follows `SPC` in normal state) has forms of its own. `C-h m` lists the keymaps
on in the buffer.

```racket
;; Several keys at once.
(define-keys global-map
  "s-[" previous-buffer
  "s-]" next-buffer)
;; The same keys while a terminal's program has the keyboard (evil's insert state there).
(evil-define-key 'insert vterm-mode-map
  "s-[" previous-buffer
  "s-]" next-buffer)

;; The leader, in evil's normal state: SPC followed by the key.
(leader-group "o" "Open")
(leader "o i" edit-init "Init file")
(leader "o s" scratch-buffer "Scratch")

;; Evil's states have keymaps of their own.
(keymap-set evil-normal-state-map "g h" describe-key)
```

The last argument of `leader` is what the which-key panel shows; `leader-group` names a
prefix. `keymap-label` does the same for any keymap's prefix:

```racket
(keymap-label global-map "C-c n" "notes")
```

A command of `#f` unbinds, as `keymap-unset` does; to make a key do nothing, bind it to
`ignore`. A remapping, Emacs's `[remap CMD]`, makes every key that would run one command run
another wherever the keymap applies:

```racket
;; A command in place of another, wherever the keymap applies.
(keymap-set global-map "<remap> <kill-current-buffer>" kill-buffer-ask)
```

`C-h k` tells you what a key runs and which file and line bound it, so you can always check
what your configuration did.

## Commands

`define-command` makes a command: a name, an effect class, a docstring and a body. It can be
bound to keys and run with `M-x`, and `C-h f` shows its docstring and source.

```racket
(define-command edit-init #:effect external
  "Visit my init file."
  (run-command 'find-file "~/.edom/init.rkt"))
```

The effect class says what the command may do: `pure` (read only), `local` (move point,
windows, prompts), `reversible` (edit; the default) or `external` (files, programs, the
network). A command may run only commands of its class or below, so `edit-init`, which
visits a file, is `external`. Whatever a command edits is one undo step.

The body uses the buffer API, with Emacs's names: `point`, `goto-char`, `insert`,
`delete-region`, `buffer-substring`, `char-after`, `point-min`, `point-max`, and positions
count as Emacs's do, from 1: `(goto-char (point-min))` is the start. `format`, `message`
and `error` take Emacs's `%s` and `%d`, and `nil` (`'()`) is false as `#f` is.

```racket
(define (newline? c) (char=? c #\newline))

(define-command duplicate-line
  "Insert a copy of the current line below it."
  (define start (scan-backward (lambda (c) (not (newline? c)))))
  (define end (scan-forward (lambda (c) (not (newline? c)))))
  (define line (buffer-substring start end))
  (goto-char end)
  (insert "\n" line))
```

A command takes arguments as Emacs's do. Run from a key or `M-x`, it reads them as its
`#:interactive` spec says, with Emacs's codes (`s` a string, `n` a number, `p` the prefix
argument, `r` the region, `f` a file name, and the others `docs/reference/lisp-api.md` lists):

```racket
(define-command (insert-twice text) #:interactive "sText: "
  "Insert TEXT twice."
  (insert text text))
```

A command can also ask with the minibuffer's readers: `read-string`, `completing-read`,
`y-or-n-p`, `yes-or-no-p`, `read-number`, `read-file-name`. The command waits for the
answer; nothing else does.

```racket
(define-command kill-buffer-ask #:effect local
  "Kill the current buffer, after asking."
  (when (y-or-n-p (format "Kill %s? " (buffer-name)))
    (run-command 'kill-current-buffer)))
```

## Hooks

`add-hook` adds a function or a command to a hook, by Emacs's names: `after-save-hook`,
`find-file-hook`, `kill-buffer-hook`, `post-command-hook`, `after-change-functions`, and
`NAME-hook` for every mode. `C-h v` on a hook lists what runs on it.

```racket
;; A command named in a hook runs as one: a mode is turned on.
(add-hook 'prog-mode-hook #'display-line-numbers-mode)
```

`#'NAME` is Emacs's `(function NAME)`: a function of your files, else the command NAME.
Each run of `prog-mode-hook`, in a buffer whose mode is or derives from `prog-mode`, turns
`display-line-numbers-mode` on there, as in Emacs. A function gets the hook's arguments (a
buffer, for most hooks), or nothing if it takes nothing:

```racket
(define opened 0 "How many files I opened.")
(define (count-opened buffer)
  (set! opened (+ opened 1)))
(add-hook 'find-file-hook count-opened)
```

A hook function runs with the hook's buffer current, as in Emacs: the buffer saved, opened,
turned to a mode. It may read and edit it, set its own values and run commands:

```racket
;; A hook function runs with the hook's buffer current.
(define (say-saved)
  (message "Saved %s" (buffer-name)))
(add-hook 'after-save-hook say-saved)

;; Prose is filled at 72 columns, in each buffer of text.
(add-hook 'text-mode-hook (lambda () (setq-local fill-column 72)))
```

It runs once the command that ran the hook has finished, since edom never makes a key wait
for Lisp: what it edits is an undo step of its own. `post-command-hook` runs after each
command you run, and not again for the commands a hook function runs.

## Modes

A buffer has one major mode, chosen from the file's name: `rust-mode`, `text-mode`,
`markdown-mode` and so on, under Emacs's names. `auto-mode-alist` adds names of your own,
with Emacs's regular expressions:

```racket
(add-to-list 'auto-mode-alist '("\\.notes\\'" . text-mode))
```

Minor modes are commands: `M-x auto-fill-mode` toggles one in the buffer, a hook turns one
on in each buffer of a kind (above), and, as in Emacs, every mode is a function: a global
mode is turned on from the init file by calling it with a positive argument (and off with
0), and `reload-init` turns it off again once the line is gone:

```racket
(global-display-line-numbers-mode 1)
```

`define-minor-mode` makes one of your own, as Emacs's does. The core makes its command, its
setting (on or off in each buffer), its hooks `NAME-hook`, `NAME-on-hook` and
`NAME-off-hook`, its keymap `NAME-map` and its entry in `C-h m`; the lighter is what the
mode line shows. The body runs each time the mode is turned on or off, inside the command
that did, with the buffer current; in it, the mode's name says whether it is on.

```racket
(define-minor-mode writing-mode
  "Keys for writing prose."
  #:lighter " Writing"
  (setq-local fill-column (if writing-mode 60 '())))
(keymap-set writing-mode-map "C-c w" fill-paragraph)
(evil-define-key 'normal writing-mode-map "g q" fill-paragraph)
```

The keymap is on wherever the mode is, above the major mode's keys, and has a part for each
of evil's states, `writing-mode-map/normal` and so on, above evil's own keys: so `g q` in
normal state is the mode's while it is on. `'()` gives the buffer the global value again.

`define-derived-mode` makes a major mode, and is in `docs/reference/lisp-api.md`.

## Advice

`advice-add` changes what a command (edom's, a package's or yours) or a Lisp function does,
with Emacs's combinators: `:around`, `:before`, `:after`, `:override`, `:before-while`,
`:before-until`, `:after-while`, `:after-until`, `:filter-args`, `:filter-return`. Here
`kill-current-buffer` runs only if the answer is yes, wherever it is run from:

```racket
(define (confirm-kill . args)
  (y-or-n-p "Kill this buffer? "))
(advice-add 'kill-current-buffer :before-while confirm-kill)
```

The advised command keeps its effect class, whatever the advice does, and its edits and the
advice's are one undo step. `C-h f` lists a command's advice and the file that added it;
`advice-remove` takes it off.

## Packages: use-package

`use-package` declares every package, whether edom has it or it is fetched from somewhere.

### Packages edom has

edom's own packages (`agda`, `bookmark`, `dired`, `envrc`, `helia`, `jinx`, `lsp`, `magit`,
`majutsu`, `marginalia`, `remote-control`, `vc`, `wgrep`) are compiled in, each named as
the Emacs package it stands for. A declaration configures one: `#:custom` sets its
settings, `#:config` runs once it is there (at once, for these), `#:hook` turns its mode on
from a hook, and `#:disabled #t` turns it off.

```racket
(use-package edom-envrc #:config (envrc-global-mode 1))     ; direnv in every project
(use-package edom-jinx #:hook (text-mode . jinx-mode))     ; spell checking in prose
(use-package edom-magit #:disabled #t)                     ; I use jj
```

`(text-mode . jinx-mode)` means: when `text-mode-hook` runs (in a buffer whose mode is or
derives from `text-mode`), turn `jinx-mode` on there.

### Packages from elsewhere

A package with `#:source` is fetched with git, from a forge (`github:`, `gitlab:`,
`codeberg:`, `sourcehut:`), a URL, or a local repository's path; `#:pin` is a tag, branch or
commit. With `#:commands`, `#:hook` or `#:bind` it loads at its first use, and until then its
commands are stubs that load it:

```racket
(use-package rainbow
  #:source "github:someone/rainbow"
  #:pin "v0.3"
  #:commands (rainbow-mode)
  #:hook (prog-mode . rainbow-mode)
  #:custom (rainbow-depth 4))
```

`#:bind` binds keys to the package's commands (a key loads it), and `:map` binds in a keymap the
package makes, once it has loaded. `#:grants` says what the package may use beyond the
editor: here it may run `rg`, and nothing else outside edom.

```racket
(use-package scratchpad
  #:source "codeberg:someone/scratchpad"
  #:grants ((process "rg"))
  #:bind (("C-c p" . scratchpad-open)
          :map scratchpad-mode-map
          ("C-c C-c" . scratchpad-save)))
```

`#:bind` also takes `[remap CMD]` as a key, and bind-key's `:prefix-map MAP :prefix KEY`;
`#:bind-keymap` binds a key to a keymap the package makes; `#:after` holds a package until
others have loaded; `#:init` runs where the form is and `#:config` once the package has
loaded. `docs/reference/lisp-api.md` has them all.

`#:load-path` uses a directory as it is, with no git, which is how you work on a package of
your own:

```racket
(use-package my-tools #:load-path "~/src/my-tools")
```

What happens to a fetched package, in order:

1. **Fetched**, once the init files have loaded, into `~/Library/Application
   Support/edom/packages/`, never into `~/.edom`. `packages.lock` beside it records the
   source, pin, commit and content hash, and while the declaration keeps its source and pin
   every start uses exactly that commit and checks that hash, so every machine that has the
   lock file gets the same code from the same init.
2. **Trusted.** Nothing of it runs until you trust its content hash. edom asks once, in a
   question that names the package, the commit, the hash, what it asks to use and the
   packages it needs; only a key you type answers it. New content (an update) is asked
   about again. Guide 7 says more.
3. **Loaded**, as its own principal, held to what `#:grants` declared.

`M-x package-update` moves a package to what its pin names now and keeps the commit before,
which `M-x package-rollback` goes back to. `package-install`, `package-delete` and
`package-autoremove` do what Emacs's do. `M-x list-packages` shows each package's source,
commit, trust and state.

An Elisp library's `Package-Requires:` are fetched from `package-recipes`, a list of names,
sources and optional pins:

```racket
(setopt package-recipes '(("dash" "github:magnars/dash.el")
                          ("s" "github:magnars/s.el" "1.13.0")))
```

## A whole configuration

Three files, as `~/.edom/`. `init.rkt`:

```racket
#lang control
;;; init.rkt --- a whole configuration, for docs/guide/02-configuring.md.
;;
;; edom loads this file at every start, after its own Lisp, and again on M-x reload-init.
;; tests/integration/tests/guides.rs loads it and checks what it does.

(require "keys.rkt"       ; my keys
         "commands.rkt")  ; my commands

;;; Looks
(setopt font "Menlo")
(setopt font-size 13)
(setopt theme 'auto)                   ; follow macOS's light and dark
(setopt theme-cycle '(paper ember))    ; what <f5> goes through

;;; Editing
(setopt fill-column 90)
(setopt key-repeat '(200 25))          ; held keys, outside insert state
(global-display-line-numbers-mode 1)

;;; The web
(setopt search-engine "https://duckduckgo.com/?q=%s")

;;; Files of a kind edom does not know
(add-to-list 'auto-mode-alist '("\\.notes\\'" . text-mode))

;;; Hooks
;; A command named in a hook runs as one: a mode is turned on.
(add-hook 'prog-mode-hook #'display-line-numbers-mode)

;; A hook function runs with the hook's buffer current.
(define (say-saved)
  (message "Saved %s" (buffer-name)))
(add-hook 'after-save-hook say-saved)

;; Prose is filled at 72 columns, in each buffer of text.
(add-hook 'text-mode-hook (lambda () (setq-local fill-column 72)))


;;; Packages edom has
(use-package edom-envrc #:config (envrc-global-mode 1))     ; direnv in every project
(use-package edom-jinx #:hook (text-mode . jinx-mode))     ; spell checking in prose
(use-package edom-magit #:disabled #t)                     ; I use jj
```

`keys.rkt`:

```racket
#lang control
;;; keys.rkt --- keys, for docs/guide/02-configuring.md.

;; Emacs's keys, in every state that does not bind them.
(keymap-set global-map "C-c d" duplicate-line)
(keymap-set global-map "C-x C-b" switch-to-buffer)
(keymap-unset global-map "C-x C-z")                 ; give C-x C-z back to what is under it

;; Several keys at once.
(define-keys global-map
  "s-[" previous-buffer
  "s-]" next-buffer)
;; The same keys while a terminal's program has the keyboard (evil's insert state there).
(evil-define-key 'insert vterm-mode-map
  "s-[" previous-buffer
  "s-]" next-buffer)

;; The leader, in evil's normal state: SPC followed by the key.
(leader-group "o" "Open")
(leader "o i" edit-init "Init file")
(leader "o s" scratch-buffer "Scratch")

;; Evil's states have keymaps of their own.
(keymap-set evil-normal-state-map "g h" describe-key)

;; A command in place of another, wherever the keymap applies.
(keymap-set global-map "<remap> <kill-current-buffer>" kill-buffer-ask)

;; which-key's name for a prefix of Emacs keys.
(keymap-label global-map "C-c n" "notes")
```

`commands.rkt`:

```racket
#lang control
;;; commands.rkt --- small commands of my own, for docs/guide/02-configuring.md.

(define-command edit-init #:effect external
  "Visit my init file."
  (run-command 'find-file "~/.edom/init.rkt"))

(define (newline? c) (char=? c #\newline))

(define-command duplicate-line
  "Insert a copy of the current line below it."
  (define start (scan-backward (lambda (c) (not (newline? c)))))
  (define end (scan-forward (lambda (c) (not (newline? c)))))
  (define line (buffer-substring start end))
  (goto-char end)
  (insert "\n" line))

(define-command kill-buffer-ask #:effect local
  "Kill the current buffer, after asking."
  (when (y-or-n-p (format "Kill %s? " (buffer-name)))
    (run-command 'kill-current-buffer)))
```

With `envrc-global-mode`, the first time you are in a project with an `.envrc` edom asks whether to
trust that directory, since direnv runs the file as a shell script; guide 7 explains trust.

Next: [coming from Emacs](03-from-emacs.md) or [coming from Neovim](04-from-nvim.md).
