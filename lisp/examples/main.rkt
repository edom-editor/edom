#lang racket/base
;; Example commands, loaded after edom's own init (lisp/init/main.rkt) by the tests and
;; the bench, never by the app (edom_lisp_host::EXAMPLE_INIT, decision 0129). They are
;; what the minimal testable system asks for: a command in the control Lisp on a key, a
;; command in elisp-lite over a third-party Elisp library, and keys for the page commands.
;; They bind `C-c` with a letter, as a user's init file may.

(require "commands.rkt"        ; control Lisp: upcase-word-at-point on C-c u
         "page-keys.rkt"       ; the page commands on C-c z, C-c n, C-c p, C-c o
         "elisp-commands.rkt") ; elisp-lite + s.el/dash.el: C-c s, C-c d (fetch them first)
