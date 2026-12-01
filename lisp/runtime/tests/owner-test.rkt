#lang racket/base
;; The owner's checked files, compared after Unicode normalization (runtime/owner.rkt,
;; spec/lisp/runtime.md#R102).

(require file/sha1
         racket/file
         rackunit
         runtime/owner)

; spec: lisp/runtime#R102
(test-case "a file checked under one form of its name loads when required under the other"
  (define dir (make-temporary-file "edom-owner-~a" 'directory))
  (define nfd (string-normalize-nfd "café.rkt"))
  (define nfc (string-normalize-nfc "café.rkt"))
  (check-not-equal? nfd nfc)
  (define file (build-path dir nfd))
  (call-with-output-file file
    (lambda (o) (write-string "#lang racket/base\n(provide v)\n(define v 7)\n" o)))
  (define sha (bytes->hex-string (call-with-input-file file sha256-bytes)))
  ;; The host lists it as the directory gave it (NFD here); the init requires it as written.
  (install-owner-guard! dir (list (cons (path->string file) sha)))
  (check-true (owner-file? (build-path dir nfc)))
  (check-equal? (dynamic-require (build-path dir nfc) 'v) 7))
