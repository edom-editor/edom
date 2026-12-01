#lang control
;;; packages.rkt --- edom's packages: the ones off until asked for, and their modes

(use-package edom-helia)       ; notes (SPC r)
(use-package edom-agda)        ; agda2-mode
(use-package remote-control)   ; edom-ctl's socket
(use-package edom-latex #:source "~/edom-packages/edom-latex")   ; AUCTeX's builds (SPC l)

;; Tools like Claude Code may only open files for me (edom-ctl open FILE[:LINE]); they read
;; nothing back (remote-control-reads stays off) and run no other method (SEC-0104).
(remote-control-mode 1)
(setopt remote-control-methods '(open))

;; Agda through ragda (agda2-mode's agda2-program-name). ragda has no --emacs-mode locate
;; or --print-agda-data-dir yet, so edom-agda asks agda for those.
(setopt edom-agda-program-name "ragda")

;; Prose and commit messages a program opens in edom ($EDITOR, edom-edit) type through the
;; Agda input method, edom-agda's (edom decision 0152).
(setopt edit-server-input-method "Agda")

;; Project environments from .envrc, once trusted (envrc-global-mode in packages.el).
(envrc-global-mode 1)
