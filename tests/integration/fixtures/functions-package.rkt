#lang control
;; A guarded package with functions of the export registry (decision 0184): it calls the
;; owner's and a native package's functions, which needs a `function` grant, and its own
;; function runs as it whoever calls it.

(define-package toy-fn
  #:version "0.1"
  #:description "Functions for the integration tests")

(define-function (toy-fn-whoami)
  "Mark the buffer as this package and go to the next buffer, which only the owner may."
  (insert "<toy>")
  (run-command 'next-buffer)
  "toy")

(define-function (toy-fn-twice n)
  #:effect pure
  "Twice N."
  (* 2 n))

(define-command toy-fn-calls-owner #:effect reversible
  "Insert what the owner's function owner-greet answers."
  (insert (owner-greet "pkg")))

(define-command toy-fn-calls-native #:effect reversible
  "Insert what the native function tally-count answers."
  (insert (number->string (tally-count))))

(define-command toy-fn-calls-own #:effect reversible
  "Insert what its own function answers, called through the registry."
  (insert (number->string (funcall 'toy-fn-twice 21))))
