#lang control
;; Fixture for control-test.rkt. The test asserts the line numbers of the definitions below.

(define-command fixture-default
  (insert "x"))

(define-command fixture-documented
  #:effect pure
  "Report where point is."
  (point))

(define-command fixture-string-body
  #:effect local
  "a lone string is the body, not a docstring")

(define (twice s) (string-append s s))

(define-command fixture-calls
  #:effect external
  "Use ordinary definitions and another command."
  (fixture-default)
  (let* ([n (+ 1 2)]
         [items (map (lambda (i) (number->string (* i n))) (list 1 2 3))])
    (when (and (= n 3) (not (null? items)))
      (insert (twice (string-join items ","))))
    (cond
      [(> (point) 100) (goto-char 1)]
      [else (insert "!")])))

(define-command fixture-fails
  (insert "before")
  (error "fixture failure"))

(define-command fixture-bad-range
  (delete-region 5 500)
  (point-max))

(keymap-set global-map "C-c 1" fixture-default)
(keymap-set special-mode-map "C-c 2" 'defined-elsewhere)
(keymap-set other-mode-map "C-c 3" fixture-calls)

(define-command fixture-context
  #:effect pure
  "Report the invocation context."
  (list (prefix-arg) (prefix-numeric-value) (invoke-args)))

;; A command as a value, for a test of `run-command`. The module provides nothing, so the
;; test asks through a command.
(define-command fixture-run-other
  #:effect external
  "Run another command through the core."
  (run-command fixture-default))
