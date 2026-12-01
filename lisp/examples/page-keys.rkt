#lang control
;; Keys for the page commands of lisp/init/page-commands.rkt, as a user's init file might
;; bind them. `C-c` with a letter is the user's in Emacs, so edom's own init leaves these
;; keys free; the tests load this file (decision 0129).

;; `eww-mode-map` is on wherever the cursor is in a rendered page.
(keymap-set eww-mode-map "C-c z" zap-element)
(keymap-set eww-mode-map "C-c n" page-next-heading)
(keymap-set eww-mode-map "C-c p" page-previous-heading)
(keymap-set eww-mode-map "C-c o" page-outline)
