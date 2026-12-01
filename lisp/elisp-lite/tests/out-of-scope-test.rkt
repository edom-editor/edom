#lang racket/base
;; out-of-scope.rkt: each entry names a test with a one-line reason (R94, C-11).
(module+ test
  (require rackunit
           racket/string
           "../out-of-scope.rkt")

  ; spec: lisp/elisp-lite#R94, lisp/elisp-lite#R99
  (test-case "every out-of-scope test has a one-line reason"
    (define suites '("s" "dash" "f" "ht" "ts" "llama" "pcase" "cl-lib" "cl-seq" "gv" "subr-x"))
    (define entries (apply append (map out-of-scope-tests suites)))
    (for ([e (in-list entries)])
      (check-true (symbol? (car e)) (format "~s" e))
      (check-true (and (string? (cdr e)) (non-empty-string? (cdr e))
                       (not (regexp-match? #rx"\n" (cdr e))))
                  (format "~s" e)))
    ;; The count the spec and the README give: ts 2, llama 20, pcase 3, cl-lib 3, gv 1.
    (check-equal? (map (lambda (s) (length (out-of-scope-tests s))) '("ts" "llama" "pcase" "cl-lib" "gv"))
                  '(2 20 3 3 1))
    (check-equal? (length entries) 29)))
