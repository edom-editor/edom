;; Guide 2's two files in one block (docs/guide/02-configuring.md): the line of init.rkt that
;; loads a file kept out of the repository, and that file's example. Read by guides.rs's
;; check that every block is in a fixture, not loaded: (load FILE NOERROR) itself is tested
;; by lisp/control/tests/load-test.rkt.
;; init.rkt
(load "private.rkt" t)     ; t: no error when there is no private.rkt

;; private.example.rkt, pushed: copy it to private.rkt and fill it in
#lang control
(setopt edom-bookmark-sync-url "https://dav.example/bookmarks.xbel")
