#lang control
;;; init.rkt --- my edom configuration (~/.edom/init.rkt)
;;
;; edom loads this after its own Lisp, at every start and on reload-init (SPC q r).
;; Each part of the configuration is a file of its own; see README.md.

(require "packages.rkt"   ; edom's packages that are off by default, and remote control
         "ui.rkt"         ; font, theme, line numbers, key repeat
         "web.rkt"        ; search engine
         "commands.rkt"   ; small commands of my own
         "keys.rkt")      ; my keys, after keybinds.el

;;; Values about me and my machines (bookmark sync, notes) live in private.rkt, which is
;;; not in the repository; private.example.rkt shows what it holds. Without it the rest
;;; works and those features stay off. t: a missing private.rkt is no error.
(load "private.rkt" t)
