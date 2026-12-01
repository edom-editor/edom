#lang control
;;; jot-user.rkt --- docs/guide/05-lisp-package.md: how a user declares the published jot.
;;; tests/integration/tests/guides.rs loads it with the source changed to a local repository.

(use-package jot
  #:source "github:you/jot"
  #:pin "v0.1"
  #:commands (jot-insert jot-tagged jot-clear jot-count)
  #:modes (jot-mode)
  #:custom (jot-prefix "* "))
