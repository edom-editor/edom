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
