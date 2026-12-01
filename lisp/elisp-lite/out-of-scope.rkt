#lang racket/base
;; Tests of the target libraries that fail because of a GNU Emacs implementation quirk rather
;; than documented behaviour. Each entry needs a one-line reason. Everything else that fails is
;; a plain failure.

(provide (protect-out out-of-scope-tests))

;; library name -> list of (test-name . reason)
(define (out-of-scope-tests library)
  (case library
    [("s") '()]
    [("dash") '()]
    [("ts")
     '((ts-format . "test defect: expects local time at two UTC offsets on one date, which no zone gives (fails in GNU Emacs too)")
       (ts-human-format-duration . "test defect: off by an hour when a daylight-saving change falls in the 400 days before today (fails in GNU Emacs too)"))]
    [("llama")
     `(
       (llama-test-101-basic . ,closures)
       (llama-test-102-basic-optional . ,closures)
       (llama-test-103-basic-rest . ,closures)
       (llama-test-104-basic-nested . ,closures)
       (llama-test-105-basic-nil . ,closures)
       (llama-test-201-unused-implicit-mandatory . ,closures)
       (llama-test-202-unused-implicit-optional . ,closures)
       (llama-test-203-unused-implicit-mixed . ,closures)
       (llama-test-301-unused-explicit-trailing . ,closures)
       (llama-test-302-unused-explicit-border . ,closures)
       (llama-test-303-unused-redundant . ,closures)
       (llama-test-401-abbrev . ,closures)
       (llama-test-402-abbrev-optional . ,closures)
       (llama-test-501-function-position . ,closures)
       (llama-test-502-vector . ,closures)
       (llama-test-502-dotted . ,closures)
       (llama-test-503-quoted . ,closures)
       (llama-test-504-backquoted . ,closures)
       (llama-test-701-llama . ,closures)
       (llama-test-801-ambiguity . ,closures))]
    [("pcase")
     '((pcase-tests-member . "checks the shape of pcase's expansion (that it uses memq)")
       (pcase-tests-quote-optimization . "checks the shape of pcase's expansion")
       (pcase-tests-mutually-exclusive . "tests pcase--mutually-exclusive-p, an internal function"))]
    [("cl-lib")
     '((cl-lib-arglist-performance . "checks that &aux leaves a compiled function's argument list alone, a byte-compiler detail")
       (cl-lib-old-struct . "cl-old-struct-compat-mode: structures as vectors from before Emacs 26")
       (old-struct . "cl-old-struct-compat-mode: structures as vectors from before Emacs 26"))]
    [("gv")
     '((gv-setter-edebug . "Edebug instrumentation"))]
    [else '()]))

;; GNU Emacs 30's interpreted closures are objects `equal' compares by their code; that is
;; their implementation (manual, "Closures": "the internal structure ... is an
;; implementation detail"). elisp-lite's closures are procedures.
(define closures "compares closures with `equal', which depends on how GNU Emacs represents them")
