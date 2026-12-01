# edom configuration

My configuration for edom, as `~/.emacs.d/` is for Emacs. edom reads it from `~/.edom`.

| File | What |
|---|---|
| `init.rkt` | Loaded at every start: requires the files below, then loads `private.rkt` if it is there. |
| `packages.rkt` | edom's packages that are off by default (edom-helia, edom-agda, remote-control), remote control's limits, the edit server's input method, `envrc-global-mode`. |
| `ui.rkt` | Font, theme, line numbers, key repeat. |
| `web.rkt` | The search engine. |
| `commands.rkt` | Small commands of my own (the `SPC c e` and `SPC c n` file openers, and `nix-rebuild` on `SPC c n r`, which runs `sudo darwin-rebuild switch` with edom's `terminal-run`). |
| `keys.rkt` | My keys, after `emacs/.emacs.d/keybinds.el`: the whole `SPC` leader map with which-key labels, Command and Option with h/j/k/l, the theme keys, consult's keys, Command-O and Command-D. |
| `private.rkt` | Not in the repository (`.gitignore`): values about me and my machines, the bookmark-sync server and user, my notes' root and author name. Without it everything else works and those features stay off. |
| `private.example.rkt` | The same as `private.rkt` with made-up values: copy it to `private.rkt` and fill it in. |

The files are `#lang control`, edom's control Lisp. `docs/notes/owner-keys.md` in edom lists every key
and whether edom binds it itself (`core`) or this directory does (`~/.edom`).

## How edom loads it

- At start edom loads its own Lisp, then `~/.edom/init.rkt`. Only if that does not exist
  does it load `~/Library/Application Support/edom/init.rkt`. *Messages* (`SPC h e`) says
  which, e.g. `Init: ~/.edom/init.rkt (in ~/dotfiles/edom)`.
- `init.rkt` may `require` files next to it (`(require "keys.rkt")`), and nothing else by
  path. `(load "private.rkt" t)` runs a file next to it if it is there (with `t`, a missing
  one is no error); a `private.rkt` made while edom runs is read at the next restart.
- Before loading, edom follows the `~/.edom` link and checks every `.rkt` file here and
  every directory from here up to `~`: each must be owned by me (or root) and not writable
  by the group or others. Files are 0644 and directories 0755 here. If one fails, none of
  this is loaded, edom starts with its own defaults, and *Messages* says why.
- edom keeps a sealed digest of these files (in Application Support, not here) and says
  in *Messages* which of them changed since the last start, so a change I did not make is
  noticed.
- An error in a file is shown in *Messages* with the file and line (`init failed:
  keys.rkt:12: ...`); edom's own keys keep working.
- `SPC q r` (`M-x reload-init`) loads everything again: it restarts edom's Lisp, puts
  every key back as edom has it, and loads these files afresh, so a key I removed is gone.
  It takes about half a second, and stops programs the Lisp had started.

## Linking it

With home-manager, in `home.nix`, so edits here apply without a rebuild:

```nix
home.file.".edom".source = config.lib.file.mkOutOfStoreSymlink "${config.home.homeDirectory}/dotfiles/edom";
```

Then `darwin-rebuild switch` once. `~/.edom` is then a link (through the nix store) to this
directory; edom resolves it and checks the files here.

## Writing keys and settings

```racket
(leader "b y" copy-whole-buffer-to-clipboard "Copy buffer")   ; SPC b y, with its label
(leader-group "b" "Buffer")                                   ; names the SPC b group
(define-keys global-map "s-h" workspace-left "s-l" workspace-right)
(define-keys evil-motion-state-map "M-h" evil-window-left)    ; normal, visual, operator
(evil-define-key 'insert vterm-mode-map "M-h" windmove-left)  ; a terminal in insert state
(keymap-label global-map "C-x r" "registers")                 ; which-key's name for a prefix
(keymap-set global-map "C-c f" fill-paragraph)                ; one key, the keymap first
(use-package edom-helia)                                      ; an edom package off by default
(leader "q q" #f)                                             ; #f unbinds
(define-command my-command #:effect reversible "Docstring." (insert "x"))

(setopt font "JuliaMono")
(setopt font-size 14)
(setopt theme 'auto)                   ; wins over the theme the last session kept
(setopt theme-cycle '(paper ember))    ; what <f5> goes through
(setopt key-repeat '(180 20))          ; or (setopt key-repeat #f) for the system's
(setopt search-engine "https://kagi.com/search?q=%s")
(setopt edom-helia-author "me")        ; a package's setting: PACKAGE-NAME
(envrc-global-mode 1)                  ; a mode, turned on as Emacs's are
(message "loaded %s" "init.rkt")       ; Emacs's format directives
```

Keymaps by Emacs's names: `global-map`, evil's `evil-normal-state-map`,
`evil-motion-state-map` (normal, visual and operator state), ..., and each mode's
`NAME-mode-map`: `vterm-mode-map` (terminals), `xwidget-webkit-mode-map` (web pages),
`eww-mode-map` (rendered pages), `dired-mode-map`. A keymap's part for one evil state is
`(evil-define-key 'insert vterm-mode-map ...)`. Commands are written by name (or as a
symbol). Positions are 1-based and `format` takes `%s`, as in Emacs.
`docs/reference/lisp-api.md` in edom is the reference, by Emacs's names.
