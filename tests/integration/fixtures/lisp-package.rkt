#lang control
;; A Lisp package of the registry (protocol 9, decision 0050): it declares itself, needs the
;; native package tally (the core's fixture package, decision 0182), and defines a command
;; the owner binds to C-c z, which inserts its setting greeting (protocol 10, decision 0055).

(define-package toy-lisp
  #:version "0.3"
  #:description "A Lisp package for the integration tests"
  #:depends (tally))

(define-setting greeting "hi" "What toy-lisp-hello inserts." #:type string)

(define-command toy-lisp-hello #:effect reversible
  "Insert the greeting."
  (insert greeting))

;; C-c z is the owner's binding (a guarded package binds only in its own keymaps):
;; tests/integration/fixtures/owner-keys.rkt and c-c-prefix.rkt.
