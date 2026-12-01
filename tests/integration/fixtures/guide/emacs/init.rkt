#lang control
;;; init.rkt --- docs/guide/03-from-emacs.md: an init.el's idioms, translated, and an Elisp
;;; library run on elisp-lite. tests/integration/tests/guides.rs loads it as ~/.edom/init.rkt,
;;; with s.el (fetched by `just fetch-elisp`, not committed) copied into elisp/.

;;; ----- the translation table, in the order of the guide ----------------------------------

(setopt fill-column 90)
(setopt font "Menlo")
(setopt font-size 13)
(setopt theme 'paper)
(global-display-line-numbers-mode 1)
(add-to-list 'auto-mode-alist '("\\.notes\\'" . text-mode))

(keymap-set global-map "C-c d" duplicate-line)
(keymap-unset global-map "C-z")
(keymap-set evil-normal-state-map "g h" describe-key)
(evil-define-key 'normal dired-mode-map "h" dired-up-directory)
(leader "o s" scratch-buffer "Scratch")
(require "keys.rkt")

(define-command duplicate-line
  "Insert a copy of the current line below it."
  (define end (scan-forward (lambda (c) (not (char=? c #\newline)))))
  (define start (scan-backward (lambda (c) (not (char=? c #\newline)))))
  (define line (buffer-substring start end))
  (goto-char end)
  (insert "\n" line))

(define-command (greet name) #:interactive "sName: "
  "Greet NAME."
  (insert (format "Hello, %s" name)))

(define-setting tab-stop 4 "Columns between tab stops." #:type int)
(define notes-dir "~/notes" "Where my notes are.")

(define (say-saved)
  (message "Saved %s" (buffer-name)))
(add-hook 'after-save-hook #'say-saved)
(add-hook 'text-mode-hook #'jinx-mode)

(define-minor-mode tidy-mode "Keep it tidy." #:lighter " Tidy"
  #:after-hook (message "tidy-mode is %s" (if tidy-mode "on" "off"))
  (setq-local fill-column (if tidy-mode 72 '())))
(evil-define-key 'normal tidy-mode-map "g =" fill-paragraph)


(define (twice orig . args) (apply orig args) (apply orig args))
(advice-add 'forward-char :around twice)

(use-package edom-wgrep #:config (message "wgrep is ready"))

;;; ----- an Elisp library ------------------------------------------------------------------

(elisp-package "elisp/s.el")         ; s.el first: snake.el requires it
(elisp-package "elisp/snake.el")
(setopt snake-upcase #f)
(keymap-set global-map "C-c _" snake-case-word)
