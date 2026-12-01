#lang racket/base
;; Helpers for the elisp-lite tests.

(require rackunit
         racket/string
         (for-syntax racket/base)
         "../main.rkt"
         "../suite.rkt")

(provide check-el
         check-el-error
         el
         with-libraries)

;; Evaluate Elisp source and return the printed representation of the last value.
(define (el src) (el->string (el-eval-string src)))

;; (check-el SOURCE EXPECTED-PRINTED)
(define-syntax (check-el stx)
  (syntax-case stx ()
    [(_ src expected)
     (syntax/loc stx
       (check-equal? (el src) expected src))]))

;; (check-el-error SOURCE ERROR-SYMBOL)
(define-syntax (check-el-error stx)
  (syntax-case stx ()
    [(_ src sym)
     (syntax/loc stx
       (check-equal? (with-handlers ([el-signal? el-signal-symbol])
                       (el-eval-string src)
                       'no-error)
                     sym
                     src))]))

;; Run BODY only when the named third-party libraries have been fetched; otherwise say so.
(define-syntax-rule (with-libraries (name ...) body ...)
  (cond
    [(and (library-available? name) ...) body ...]
    [else
     (eprintf "SKIPPED: tests needing third_party/{~a} (run `nix develop -c scripts/fetch-elisp.sh`)\n"
              (string-join (list name ...) ","))]))
