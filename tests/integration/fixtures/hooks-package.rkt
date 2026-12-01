#lang control
;; A guarded package with hooks and services (package model step 8): it hears and runs its
;; own hook; another principal's hook it hears only with a `hook` grant and never runs; an
;; owner-only hook it never hears; a service it answers only with a `service` grant.

(define-package toy-hk
  #:version "0.1"
  #:description "Hooks and services for the integration tests")

(define-hook toy-hk-done-functions
  "Run when toy-hk is done, with what it did."
  #:args (what))

(define got "")
(define (got! what) (set! got (string-append got what ";")))

(add-hook 'toy-hk-done-functions (lambda (what) (got! what)))

(define-command toy-hk-run-own #:effect reversible
  "Run its own hook."
  (run-hook-with-args 'toy-hk-done-functions "own"))

(define-command toy-hk-hear-owner #:effect reversible
  "Hear the owner's hook."
  (add-hook 'owner-ping-functions (lambda (word) (got! (string-append "owner " word)))))

(define-command toy-hk-run-owners #:effect reversible
  "Run the owner's hook, as if he had pinged."
  (run-hook-with-args 'owner-ping-functions "fake"))

(define-command toy-hk-hear-declined #:effect reversible
  "Hear the directories the owner declined to trust."
  (add-hook 'trust-declined-functions (lambda (dir) (got! dir))))

(define-function (toy-hk-annotate category candidate)
  #:effect pure
  "Say something of every candidate."
  "toy says")

(define-command toy-hk-provide #:effect reversible
  "Answer the prompts' annotations."
  (provide-service 'annotate 'toy-hk-annotate))

(define-command toy-hk-got #:effect reversible
  "Insert what its hook functions got."
  (insert got))
