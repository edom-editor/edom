#lang control
;;; keys.rkt --- keys, for docs/guide/02-configuring.md.

;; Emacs's keys, in every state that does not bind them.
(keymap-set global-map "C-c d" duplicate-line)
(keymap-set global-map "C-x C-b" switch-to-buffer)
(keymap-unset global-map "C-x C-z")                 ; give C-x C-z back to what is under it

;; Several keys at once.
(define-keys global-map
  "s-[" previous-buffer
  "s-]" next-buffer)
;; The same keys while a terminal's program has the keyboard (evil's insert state there).
(evil-define-key 'insert vterm-mode-map
  "s-[" previous-buffer
  "s-]" next-buffer)

;; The leader, in evil's normal state: SPC followed by the key.
(leader-group "o" "Open")
(leader "o i" edit-init "Init file")
(leader "o s" scratch-buffer "Scratch")

;; Evil's states have keymaps of their own.
(keymap-set evil-normal-state-map "g h" describe-key)

;; A command in place of another, wherever the keymap applies.
(keymap-set global-map "<remap> <kill-current-buffer>" kill-buffer-ask)

;; which-key's name for a prefix of Emacs keys.
(keymap-label global-map "C-c n" "notes")
