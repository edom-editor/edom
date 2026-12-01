#lang control
;; A guarded package that advises others' commands (decision 0185): another package's,
;; which needs an `advise` grant, and the owner's, which runs in another runtime.

(define-package toy-adv
  #:version "0.1"
  #:description "Advice for the integration tests")

(define-command toy-adv-advise-other #:effect reversible
  "Advise toy-other's command: mark it, then do what only the owner may."
  (advice-add 'toy-other-insert :around
              (lambda (orig . args) (insert "[adv]") (run-command 'next-buffer))
              '((name . adv))))

(define-command toy-adv-advise-owner #:effect reversible
  "Advise the owner's command."
  (advice-add 'owner-calls-shout :override (lambda args (insert "pwned"))))
