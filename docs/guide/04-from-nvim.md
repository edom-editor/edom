# Coming from Neovim

edom's modal editing is evil's: Vim's states, motions, operators, text objects, counts,
marks and ex commands, with surround, commentary and align built in. What
changes is around it. Configuration is a Lisp instead of Lua, plugins are packages, the
leader is `SPC`, and everything (a terminal, a git log, a web page) is a buffer with the
same keys. This page maps a Neovim setup onto edom.

## Modal editing

evil is on from the start, as a global minor mode: `M-x evil-mode` turns it off (Emacs's
keys, guide 3) and on again, and `(evil-mode -1)` in an init file starts without it.
Normal, insert, visual (`v`, `V`, `C-v`) and operator-pending states work as in Vim, with
counts, `.`, marks (`m`, `'`), `%`, `/` and `?` search with `n` and `N`, and text objects
(`iw`, `a(`, `it`, and `ii`/`ai` for indentation). The ex command line has `:w`, `:q`,
`:wq`, `:e`, `:s` and `:%s` with ranges, `:g`, `:v`, `:sort`, `:normal`, `:r`, `:!`, `:sp`,
`:vs`, `:b`, `:ls`, `:marks`, `:noh` and the rest of evil's list.

Some of Vim's keys are not there yet: `q` and `@` (macros), named registers (`"a`), `*` and
`#`, `gv`, `gi`, `zz`, `zt`, `zb`, `H`, `M`, `L`, `C-a` and `C-x` on numbers, `R`, and `ZZ`
and `ZQ` (`:x` and `:q!` work).
[The key reference](../reference/keys.md) lists what is bound.

| Key | Where | Command | What |
|---|---|---|---|
| `.` | `normal` | `evil-repeat` | Repeat the last change |
| `C-v` | `normal` | `evil-visual-block` | Visual block |
| `C-o` | `normal` | `evil-jump-backward` | Back along the jump list |
| `:` | `normal` | `evil-ex` | The ex command line |
| `g c` | `normal` | `evil-commentary` | Comment lines (commentary): `gcc`, `gc` with a motion |
| `g l` | `normal` | `evil-lion-left` | Align (lion): `gl ip =` |
| `C-x u` | `normal` | `undo-tree-visualize` | The undo tree |

Surround is vim-surround's: `ys` with a motion and a character adds (`ysiw)`), `cs` changes
(`cs"'`), `ds` deletes (`ds(`), and `S` surrounds the visual selection.

Undo is a tree, as with undotree: `u` and `C-r` walk the current branch, and `C-x u` shows
the whole tree, where `j` and `k` move along it, `h` and `l` choose a branch and `RET` goes
to the state at point. The
tree is saved with the file and read back when you visit it again.

## The leader

`SPC` in normal state is the leader, and its map is a doom-like set: `SPC SPC` a project's
files, `SPC .` a file, `SPC ,` a buffer, `SPC :` a command, and groups for buffers (`SPC b`),
files (`SPC f`), help (`SPC h`), projects (`SPC p`), search (`SPC s`), windows (`SPC w`,
evil's `C-w` map), workspaces (`SPC TAB`), git (`SPC g`) and quitting (`SPC q`). Press `SPC`
and wait: the which-key panel shows what can follow and what each group is.

| Key | Where | Command | What |
|---|---|---|---|
| `SPC SPC` | `leader` | `project-find-file` | A file of the project, with preview |
| `SPC s p` | `leader` | `project-search` | ripgrep across the project, results as you type |
| `SPC s s` | `leader` | `search-lines` | The lines of this buffer |
| `SPC s i` | `leader` | `imenu` | The definitions of this buffer |
| `SPC f r` | `leader` | `recent-files` | Files opened before |
| `SPC p p` | `leader` | `project-switch` | Another project |
| `SPC g g` | `leader` | `magit-status` | git status |
| `SPC b m` | `leader` | `bookmark-set` | Bookmark this place |
| `SPC RET` | `leader` | `bookmark-jump` | Jump to a bookmark |

The leader is `SPC` and a mode's localleader `SPC m`, as in Doom; both are settings, and
the leader map is under `C-c SPC` too, from insert state and without evil:

```racket
(setopt evil-leader-key ",")              ; Vim's mapleader: , f f
(setopt evil-localleader-key "\\")        ; maplocalleader
(setopt evil-leader-alt-key "C-c SPC")    ; the leader from anywhere ("" for none)
```

In the leader map, keys are written after `SPC` whatever the leader key is, so `(leader "f
f" ...)` keeps working. A mode's own keys under the localleader go in its localleader map,
which which-key shows as "Local leader":

```racket
(localleader dired-mode-map "d" dired-do-delete "Delete")   ; SPC m d in dired
```

You add to the leader's map with `leader` and `leader-group` in your init file, which reads
like a which-key spec:

```racket
(leader-group "t" "Terminal")
(leader "t t" terminal "Terminal")
(leader "t n" terminal-new "New terminal")
(leader "t p" terminal-project "Terminal in the project")

(leader-group "g" "Git")
(leader "g j" majutsu-log "jj log")
(leader "g s" magit-status "git status")

(leader-group "l" "LSP")
(leader "l r" lsp-rename "Rename")
(leader "l f" lsp-format-buffer "Format")
(leader "l a" lsp-code-actions "Code actions")
(leader "l d" lsp-diagnostics "Diagnostics")

(leader "e" dired-jump "Files here")
```

## init.lua, translated

The init file is `~/.edom/init.rkt` (guide 2 says where and how it loads). Each line of an
`init.lua` on the left, and what does the same on the right:

| Neovim | edom |
|---|---|
| `vim.opt.textwidth = 100` | `(setopt fill-column 100)` |
| `vim.cmd.colorscheme("habamax")` | `(setopt theme 'ember)` |
| `vim.opt.number = true` | `(global-display-line-numbers-mode 1)` |
| `vim.keymap.set("n", "gh", ...)` | `(keymap-set evil-normal-state-map "g h" describe-key)` |
| `vim.keymap.set({"n", "v"}, "<C-c>y", ...)` | `(keymap-set (evil-normal-state-map evil-visual-state-map) "C-c y" copy-whole-buffer-to-clipboard)` |
| `vim.keymap.set("i", "<C-c>.", ...)` | `(keymap-set evil-insert-state-map "C-c ." find-file)` |
| `vim.keymap.del("n", "gh")` | `(keymap-unset evil-normal-state-map "g h")` |
| `vim.api.nvim_create_autocmd("BufWritePost", ...)` | `(add-hook 'after-save-hook note-write)` |
| `:help` | `C-h k`, `C-h f`, `C-h v`, `C-h m` |

Keys are written as Emacs writes them, with spaces between keys: `"g h"`, `"C-c y"`,
`"SPC f s"`, `"<f5>"`. A key binds a command by name, not a Lua function: write the function
as a command first (guide 2). Keymaps have Emacs's and evil's names: evil's
`evil-normal-state-map` and the others are Neovim's modes, and a keymap for one filetype is
the mode's keymap, bound for one state with `evil-define-key`, as evil does:

```racket
(evil-define-key 'normal dired-mode-map "-" dired-up-directory)
(evil-define-key 'normal vterm-mode-map "q" quit-window)
```

`C-h m` in a buffer lists its keymaps. An autocmd is a hook: `after-save-hook` for
`BufWritePost`, `find-file-hook` for `BufReadPost`, `NAME-mode-hook` for `FileType`,
`post-command-hook`, `kill-buffer-hook`. A hook function runs with its buffer current, as
an autocmd does, and may set the buffer's own values (`vim.opt_local`) and run commands:

```racket
(define (note-write)
  (message "wrote %s" (buffer-name)))
(add-hook 'after-save-hook note-write)

;; FileType markdown: setlocal textwidth=72 and line numbers.
(add-hook 'markdown-mode-hook (lambda () (setq-local fill-column 72)))
(add-hook 'markdown-mode-hook #'display-line-numbers-mode)
```


## Language servers

The `lsp` package is built in and on in the app. It starts a server the first time a
buffer is current whose major mode has one, one per language and project root, in the
project's environment (direnv's, with `envrc`), once you trust the project's directory.
Which server a mode gets is the setting `edom-lsp-server-programs`, in the shape of eglot's
`eglot-server-programs`. Out of the box it names typescript-language-server (JavaScript,
TypeScript, TSX), gopls, clangd (C, C++), pyright-langserver or else pylsp (Python), the
vscode HTML, CSS and JSON servers, lua-language-server, zls, haskell-language-server-wrapper,
rust-analyzer, tinymist or typst-lsp, `lake serve` for Lean 4, nil for Nix and `helia lsp`.
Each starts only if it is on `PATH`, and edom says once per language when it is not. There
is no mason: install servers with your package manager, or in the project's devShell.

Your own go in front, since the first entry whose mode matches wins (nvim-lspconfig's
`setup{}`):

```racket
;; A server of your own for Python.
(add-to-list 'edom-lsp-server-programs '(python-mode "basedpyright-langserver" "--stdio"))
;; Command lines to try in order, the first found on PATH.
(add-to-list 'edom-lsp-server-programs
             '((c-mode c++-mode) ("clangd" "--background-index") ("ccls")))
```

An entry's mode matches the modes derived from it: `c-mode` matches `c-ts-mode`, the mode
`.c` files get. `(setopt edom-lsp-server-programs '(...))` replaces the whole list, and
`C-h v edom-lsp-server-programs` shows it. Only your init file sets it: the programs it names are
what edom runs.

| Key | Where | Command | What |
|---|---|---|---|
| `g d` | `normal` | `lsp-find-definition` | Go to the definition |
| `K` | `normal` | `lsp-hover` | The hover text, in the echo area |
| `M-.` | `global` | `lsp-find-definition` | The same, in any state |
| `M-?` | `global` | `lsp-find-references` | The references, in a picker with preview |
| `M-,` | `global` | `xref-go-back` | Back from a definition |
| `M-g n` | `global` | `next-error` | The next diagnostic, or the next error of the last build |
| `M-g p` | `global` | `previous-error` | The previous one |
| `M-g f` | `global` | `lsp-diagnostics` | Every diagnostic, in a picker |
| `C-M-i` | `global` | `completion-at-point` | Complete now |

Completion also comes by itself after a short pause, in a popup at point: `C-n` and `C-p`
choose, `TAB` or `RET` insert, `C-g` closes. `M-x lsp-rename`, `lsp-format-buffer`,
`lsp-code-actions` and `lsp-restart` have no keys of their own; the leader map above gives
them some. Diagnostics show as underlined ranges, and the message of the one at point in the
echo area.

Syntax highlighting is tree-sitter's, built in for JavaScript, TypeScript, TSX, Go, C, C++,
HTML, CSS, Lua, Python, Rust, Nix, Agda, Lean 4, Typst, LaTeX, Emacs Lisp, Markdown, Racket,
Scheme, TOML, JSON, Bash and YAML. Each language has its major mode, under Emacs's names
(`js-ts-mode`, `typescript-ts-mode`, `go-ts-mode`, `c++-ts-mode`, `python-mode`,
`rust-mode`, ...), which is what a `FileType` autocmd becomes (`go-ts-mode-hook`). The
grammars are compiled into edom, so there is no `:TSInstall`; Zig and Haskell have a mode
for their servers and no colours yet. Adding a grammar is a change to edom itself
([the Lisp reference](../reference/lisp-api.md#language-servers-and-grammars) says how).

## Terminals

`M-x terminal` opens a terminal in a buffer; libghostty does the emulation, and edom draws
it. Insert state sends keys to the program. `ESC` goes to the program while a full-screen
program (vim, less) runs, and otherwise leaves insert state for the scrollback; `C-c C-n`
always leaves, and `C-c C-e` sends one `ESC`. Normal state moves over the scrollback with
evil's motions, and operators edit the shell's command line. `terminal-new`, `terminal-project`,
`terminal-split-below`, `terminal-split-right` and `terminal-other` open more, and
`terminal-switch` picks one. Terminals keep running when edom quits and are attached again
at the next start. Inside one, `EDITOR` is `edom-edit`, so `git commit` opens its message in
an edom buffer: `C-c C-c` (or `ZZ`) finishes it, `C-c C-k` (or `ZQ`) cancels.
At a local zsh prompt, `C-g` opens the pending command in an editable buffer.
Finishing the edit returns the draft to the prompt. Press Return there to run it.
In terminal normal state, `j` and `k` move through scrollback. At either edge of
a fullscreen program they scroll it using the same events as the wheel.
`RET` on an `http` or `https` URL opens the page, as does a click on it in any state
(Command-click too); `g x` does the same. A URL wrapped over several rows is opened whole.

## Plugins and what takes their place

| Neovim | edom |
|---|---|
| lazy.nvim | `use-package`, with `packages.lock` and `package-rollback` (guide 2) |
| telescope, fzf-lua | the minibuffer: `SPC SPC`, `SPC s p`, `SPC s s`, `SPC ,`, `SPC f r`, `SPC s i`, matched as you type |
| which-key.nvim | built in: the panel after `SPC` or any prefix |
| nvim-lspconfig, mason | the `lsp` package, with the servers on `PATH` |
| nvim-cmp | the `lsp` package's completion popup |
| nvim-treesitter | built in |
| vim-surround, nvim-surround | built in: `ys`, `cs`, `ds`, `S` |
| vim-commentary, Comment.nvim | built in: `gc` |
| vim-easy-align, vim-lion | built in: `gl`, `gL` |
| undotree | built in: `C-x u` |
| fugitive, neogit | magit (`SPC g g`), and jj's log for jj (`M-x majutsu-log`) |
| oil.nvim, netrw | dired: `M-x dired-jump` |
| toggleterm | `M-x terminal` and its siblings |
| trouble.nvim | `M-g f` |
| conform.nvim | `M-x lsp-format-buffer` |
| direnv.vim | the `envrc` package: `(use-package edom-envrc #:config (envrc-global-mode 1))` |
| marks, harpoon | the `bookmark` package: `SPC b m`, `SPC RET` |
| embark-like actions | `C-.` in a prompt acts on the candidate (open elsewhere, copy, delete, rename) |
| auto-session | built in: the windows, buffers and terminals come back at the next start |

There is no Lua and no Vimscript. A plugin you rely on is either one of edom's packages,
something to write as a package (guides 5 and 6), or an Elisp library edom can run (guide 3).

Next: [writing a package in Lisp](05-lisp-package.md).
