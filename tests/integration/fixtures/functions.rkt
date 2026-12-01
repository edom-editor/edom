#lang control
;; The owner's functions and the commands that call functions by name (decision 0184): the
;; export registry's functions, defined here, in a native package (tally's `tally-count`),
;; in an approved Elisp library (s.el, which the examples load as the owner) and in a
;; guarded package (tests/integration/fixtures/functions-package.rkt).

(define-function (owner-greet name)
  #:effect pure
  "Greet NAME."
  (string-append "hi " name))

(define-function (owner-stamp)
  "Insert a stamp at point and return how long it is."
  (insert "[stamp]")
  7)

(define-command owner-calls-native #:effect reversible
  "Insert what the native function tally-count answers, called by its name."
  (insert (number->string (tally-count))))

(define-command owner-runs-tally-words #:effect reversible
  "Insert the value tally-words returns to run-command."
  (insert (number->string (run-command 'tally-words))))

(define-command owner-calls-elisp #:effect reversible
  "Insert what s.el's s-snake-case answers, called by its name."
  (insert (s-snake-case "fooBar")))

(define-command owner-calls-package #:effect reversible
  "Insert what the guarded package's function answers."
  (insert (toy-fn-whoami)))

(define-command owner-calls-nothing #:effect reversible
  "Call a name nothing defines."
  (no-such-function-anywhere 1))
