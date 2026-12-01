#lang control
;;; ui.rkt --- how edom looks and how keys repeat (ui.el)

(setopt font "JuliaMono")
(setopt font-size 14)

;; Follow macOS (light and dark as last chosen). This wins over the theme the session
;; kept; <f5> goes through edom's ten themes, (setopt theme-cycle '(paper ember ...))
;; changes which.
(setopt theme 'auto)

;; Line numbers everywhere but terminals, pages and the minibuffer.
(global-display-line-numbers-mode 1)

;; Held keys repeat faster than macOS's fastest setting, outside insert state (EV-0017).
(setopt key-repeat '(180 20))
