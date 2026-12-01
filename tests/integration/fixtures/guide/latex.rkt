#lang control
;;; latex.rkt --- docs/guide/03-from-emacs.md's LaTeX lines, loaded as an init file by
;;; edom-latex's tests (tests/latex.rs), its #:source replaced by the package under test.

(use-package edom-latex
  #:source "~/edom-packages/edom-latex"                          ; or its git URL
  #:custom (edom-latex-engine 'xetex)                            ; AUCTeX's TeX-engine
           (edom-latex-shell-escape-directories '("~/thesis"))  ; minted needs it
  #:config (localleader LaTeX-mode-map "c" TeX-command-master "compile")
           (localleader LaTeX-mode-map "v" TeX-view "view"))
