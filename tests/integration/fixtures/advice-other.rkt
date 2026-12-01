#lang control
;; A second guarded package, whose command the first advises (decision 0185).

(define-package toy-other
  #:version "0.1"
  #:description "A command for the advice tests")

(define-command toy-other-insert #:effect reversible
  "Insert other."
  (insert "other"))
