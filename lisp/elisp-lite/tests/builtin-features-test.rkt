#lang racket/base
;; builtin-features.txt is what elisp-lite provides itself (decision 0104): the core reads it
;; to leave out of an Elisp library's Package-Requires what needs no fetching, so it must
;; list exactly the features elisp-lite starts with and those it sets up on first require.

(module+ test
  (require rackunit
           racket/file
           racket/list
           racket/runtime-path
           "../main.rkt"
           (only-in "../core.rkt" lazy-features)
           (only-in "../data.rkt" features))

  (define-runtime-path listed "../builtin-features.txt")

  ; spec: lisp/elisp-lite#R32
  (test-case "builtin-features.txt lists what elisp-lite provides"
    (define in-file
      (sort (for/list ([line (in-list (file->lines listed))]
                       #:unless (or (string=? (string-trim* line) "")
                                    (regexp-match? #rx"^#" line)))
              (string-trim* line))
            string<?))
    (define provided
      (sort (remove-duplicates
             (map symbol->string (append features (hash-keys lazy-features))))
            string<?))
    (check-equal? in-file provided)))

(define (string-trim* s) (regexp-replace* #rx"^[ \t]+|[ \t\r]+$" s ""))
