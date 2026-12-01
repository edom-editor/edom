#lang control
;; Commands for tests/integration/tests/protocol3.rs: Lisp commands that run other commands
;; through the core with `run-command`.

(define-command stamp-line
  #:effect reversible
  "Insert a bracket, open a line with the core's newline command, and close the bracket."
  (insert "[")
  (run-command 'newline)
  (insert "]"))

(define-command shout-and-stamp
  #:effect reversible
  "Run a control-Lisp command, an elisp-lite command and a command of this file, by name."
  ;; upcase-word-at-point is lisp/examples/commands.rkt's; snake-case-word is written in elisp-lite.
  (run-command 'upcase-word-at-point)
  (run-command 'snake-case-word)
  (run-command stamp-line))

(define-command overreach
  #:effect local
  "Declared local, so the core refuses to run a command that edits for it."
  (run-command 'forward-char)
  (run-command 'newline))

(define (forever) (forever))

(define-command spin
  #:effect pure
  "Say so, and never finish."
  (message "spinning")
  (forever))

(define-command insert-then-spin
  #:effect reversible
  "Edit, then run a command that never finishes."
  (insert "kept")
  (run-command spin)
  (insert "never"))

(define-command ask-then-edit
  #:effect reversible
  "Open the core's switch-to-buffer prompt and go on editing."
  (run-command 'switch-to-buffer)
  (insert "went on"))

(keymap-set global-map "C-c t s" stamp-line)
(keymap-set global-map "C-c t a" shout-and-stamp)
(keymap-set global-map "C-c t o" overreach)
(keymap-set global-map "C-c t f" insert-then-spin)
(keymap-set global-map "C-c t q" ask-then-edit)
