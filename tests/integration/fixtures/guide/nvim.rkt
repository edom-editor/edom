#lang control
;;; nvim.rkt --- docs/guide/04-from-nvim.md: an init.lua's habits in edom, loaded as an init
;;; file by tests/integration/tests/guides.rs.

;;; ----- the translation table, in the order of the guide ----------------------------------

(setopt fill-column 100)
(setopt theme 'ember)
(global-display-line-numbers-mode 1)

(keymap-set evil-normal-state-map "g h" describe-key)
(keymap-set (evil-normal-state-map evil-visual-state-map) "C-c y" copy-whole-buffer-to-clipboard)
(keymap-set evil-insert-state-map "C-c ." find-file)
(keymap-unset evil-normal-state-map "g h")

(define (note-write)
  (message "wrote %s" (buffer-name)))
(add-hook 'after-save-hook note-write)

;; FileType markdown: setlocal textwidth=72 and line numbers.
(add-hook 'markdown-mode-hook (lambda () (setq-local fill-column 72)))
(add-hook 'markdown-mode-hook #'display-line-numbers-mode)

;;; ----- a leader map, as a which-key spec -------------------------------------------------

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

;;; ----- language servers ------------------------------------------------------------------

;; A server of your own for Python.
(add-to-list 'edom-lsp-server-programs '(python-mode "basedpyright-langserver" "--stdio"))
;; Command lines to try in order, the first found on PATH.
(add-to-list 'edom-lsp-server-programs
             '((c-mode c++-mode) ("clangd" "--background-index") ("ccls")))

;;; ----- keys of one mode, in one state ----------------------------------------------------

(evil-define-key 'normal dired-mode-map "-" dired-up-directory)
(evil-define-key 'normal vterm-mode-map "q" quit-window)

