#lang racket/base
;; The cross-language corpus (decision 0153): protocol/tests/corpus/ holds every sample
;; message of protocol/src/message.rs as the Rust writer writes it (the Rust test
;; the_cross_language_corpus_is_current_and_decodes keeps it current). wire.rkt must read
;; each one and write it back byte for byte, and decode every message the core sends.

(require rackunit
         racket/file
         racket/list
         racket/runtime-path
         racket/string
         "../wire.rkt")

(define-runtime-path corpus "../../../protocol/tests/corpus")

(define files
  (sort (for/list ([p (in-list (directory-list corpus))]
                   #:when (regexp-match? #rx"[.]sexp$" (path->string p)))
          (path->string p))
        string<?))

(test-case "the corpus is there, both ways"
  (check-true (> (length (filter (lambda (f) (string-prefix? f "core-")) files)) 10))
  (check-true (> (length (filter (lambda (f) (string-prefix? f "lisp-")) files)) 20)))

(for ([name (in-list files)])
  (define text (file->string (build-path corpus name)))
  (define line (string-trim text "\n" #:left? #f))
  (test-case (format "~a reads and writes back byte for byte" name)
    (define datum (wire-string->datum line))
    (check-equal? (datum->wire-string datum) line)
    ;; As a frame too: the bytes on the socket are the same text.
    (define out (open-output-bytes))
    (write-frame datum out)
    (check-equal? (read-frame (open-input-bytes (get-output-bytes out))) datum))
  (when (string-prefix? name "core-")
    (test-case (format "~a decodes as a message the runtime knows" name)
      (define message (decode-core-message (wire-string->datum line)))
      (check-false (unknown-message? message) name))))
