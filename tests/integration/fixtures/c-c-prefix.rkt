#lang control
;; Makes C-c a prefix for the package tests, without the examples (which load s.el
;; as the owner: the tests load it as a guarded package, which may not redefine the
;; owner's functions, SEC-0084).
(keymap-set global-map "C-c u" 'upcase-word-at-point)
;; The owner's key for the guarded toy package's command (keymaps R90).
(keymap-set global-map "C-c z" 'toy-lisp-hello)
