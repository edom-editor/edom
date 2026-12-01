#lang control
;; Advice at the export registry from the owner's control Lisp (decision 0185): on a function
;; of the registry defined here, on a native command (outside its native advice), and on a
;; native function answered at once, which is refused.

(define-function (owner-shout s)
  #:effect pure
  "S, shouted."
  (string-append s "!"))

(advice-add 'owner-shout :filter-return (lambda (v) (string-append "<" v ">"))
            '((name . wrap)))

(define-command owner-calls-shout #:effect reversible
  "Insert what owner-shout answers, called here."
  (insert (owner-shout "hi")))

;; Innermost by its depth, and still outside the native advice: the editor's thread never
;; waits for this runtime inside native advice.
(advice-add 'advtest-insert :around
            (lambda (orig . args) (insert "(") (orig) (insert ")"))
            '((depth . 100)))

;; A function answered at once on the editor's thread: Lisp advice on it is refused.
(advice-add 'advtest-twice :before (lambda args #f))
