#lang control
;;; leaders.rkt --- docs/guide/03-from-emacs.md's and 04-from-nvim.md's leader and evil
;;; lines, loaded as an init file by tests/integration/tests/guides.rs.

(setopt evil-leader-key ",")              ; Vim's mapleader: , f f
(setopt evil-localleader-key "\\")        ; maplocalleader
(setopt evil-leader-alt-key "C-c SPC")    ; the leader from anywhere ("" for none)

(localleader dired-mode-map "d" dired-do-delete "Delete")   ; SPC m d in dired

(evil-mode -1)        ; or (setopt evil-mode #f): Emacs's keys only
