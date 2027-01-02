#lang control
;;; demo.rkt --- the configuration edom's films are made with (scripts/demo.py)
;;
;; Everything else a film shows is edom's default: the keys are those of
;; docs/reference/keys.md, and the leader keys below.

;; A dark theme whatever the Mac it is made on shows, in boxes in the middle.
(setopt theme 'panda-night)
(setopt prompt-placement "center")
(setopt preview-placement "center")

;; Text large enough to read in a GIF on GitHub, which shows it about 830 pixels wide.
(setopt font "JetBrains Mono, JuliaMono")
(setopt font-size 22)
(setopt line-spacing 4)
(global-display-line-numbers-mode 1)
(add-hook 'help-mode-hook (lambda _ (visual-line-mode 1) (message "")))

;; Terminals on the leader: edom binds C-c C-t and the like, in a terminal only.
(leader-group "t" "Terminal")
(leader "t t" terminal "Terminal")
(leader "t n" terminal-new "New terminal")
(leader "t v" terminal-split-right "Split right")
(leader "t b" terminal-switch "Switch terminal")
(leader-group "e" "Eval")
(leader "e b" eval-buffer "Eval buffer")

;; Agda (the agda on PATH) and helianthus notes, which are off until asked for.
(use-package edom-agda)
(use-package edom-helia)
