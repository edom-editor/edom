#lang control
;;; demo.rkt --- what the demo's runs set after the owner's files (scripts/demo.py)
;;
;; The owner's ui.rkt follows macOS's appearance; a film looks the same whatever the Mac
;; it is made on shows.
(setopt theme 'edom-dark)

;; Text large enough to read in a README's GIF: about 1.6 times the owner's 14.
(setopt font-size 22)

;; Agda (the agda on PATH), for the Agda shot.
(use-package edom-agda)
