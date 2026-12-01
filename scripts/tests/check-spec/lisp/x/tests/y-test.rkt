#lang racket/base
;; A fixture of scripts/tests/test_check_spec.py: not run.
(require rackunit)

; spec: core/thing#R3a
(test-case "a case" (check-true #t))

; spec: core/thing#R1
(test-case "a case no spec cites" (check-true #t))
