#lang control
;; An init file that asks the owner something while it loads (decision 0094), for
;; tests/integration/tests/lisp_readers.rs.

(define init-answer (read-string "Which theme? "))

(define-command init-asks-show "Insert what the init file was answered."
  (insert init-answer))
(keymap-set global-map "C-c i" init-asks-show)
