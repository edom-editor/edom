#lang control
;; The owner's keys for the test packages' commands: a guarded package binds only in its
;; own keymaps (spec/input/keymaps.md R90), so the owner's init binds them in `global`.
(keymap-set global-map "C-c z" 'toy-lisp-hello)
(keymap-set global-map "C-c h" 'toy-hooks-count)
(keymap-set global-map "C-c H" 'toy-hooks-stop)
(keymap-set global-map "C-c t" 'toy-hooks-toggles)
