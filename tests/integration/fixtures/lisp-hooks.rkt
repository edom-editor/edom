#lang control
;; A Lisp package that hooks an event (protocol 11, decision 0056): it counts the buffers
;; killed while it is enabled; C-c h inserts the count, C-c H stops counting. It defines a
;; minor mode (decision 0057) whose body notes each toggle; C-c t inserts them.

(define-package toy-hooks
  #:version "0.1"
  #:description "Hooks for the integration tests")

(define killed 0)
(define (note-killed buffer)
  (set! killed (+ killed 1)))

(add-hook 'kill-buffer-hook note-killed)

(define-command toy-hooks-count #:effect reversible
  "Insert how many buffers were killed."
  (insert (number->string killed)))

(define-command toy-hooks-stop #:effect local
  "Stop counting."
  (remove-hook 'kill-buffer-hook note-killed))

;; Its keys are the owner's (tests/integration/fixtures/owner-keys.rkt): a guarded
;; package binds only in its own keymaps.

(define toggles '())
(define-minor-mode toy-shout-mode "Shout what is typed." #:lighter " Shout"
  (set! toggles (cons (if toy-shout-mode "on" "off") toggles)))

(define-command toy-hooks-toggles #:effect reversible
  "Insert the toggles of toy-shout-mode seen."
  (insert (format "%s" (reverse toggles))))

