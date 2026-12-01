#lang control
;;; jot.rkt --- quick notes in any buffer: the package of docs/guide/05-lisp-package.md.

(define-package jot
  #:version "0.1"
  #:description "Quick notes in any buffer")

;;; Settings: jot-prefix and jot-tags to the user.

(define-setting prefix "- " "What starts each jot." #:type string)
(define-setting tags '("todo" "idea" "question")
  "The tags jot-tagged offers."
  #:type (list-of string))

;;; Helpers

(define (jot-line? line) (string-prefix? line prefix))

(define (count-jots text)
  (length (filter jot-line? (string-split text "\n"))))

(define (buffer-text) (buffer-substring (point-min) (point-max)))

;;; Commands

(define-command (jot-insert text) #:interactive "sJot: "
  "Insert TEXT as a jot, on a line of its own."
  (insert prefix text "\n"))

(define-command jot-tagged
  "Insert a jot with a tag, read with completion."
  (define tag (completing-read "Tag: " tags nil t))
  (define text (read-string (format "Jot (%s): " tag)))
  (insert prefix "[" tag "] " text "\n"))

(define-command jot-clear
  "Delete every jot of this buffer, after asking."
  (define text (buffer-text))
  (define n (count-jots text))
  (when (and (> n 0) (y-or-n-p (format "Delete %s jots? " n)))
    (define kept (filter (lambda (l) (not (jot-line? l))) (string-split text "\n" #:trim? #f)))
    (delete-region (point-min) (point-max))
    (insert (string-join kept "\n"))))

(define-command jot-count #:effect pure
  "Say how many jots this buffer has."
  (message "%s jots" (count-jots (buffer-text))))

;;; A minor mode with keys of its own

(define-minor-mode jot-mode
  "Keys for jotting."
  #:lighter " Jot"
  (message "jot-mode is %s" (if jot-mode "on" "off")))

(keymap-set jot-mode-map "C-c j" jot-insert)
(keymap-set jot-mode-map "C-c t" jot-tagged)
(evil-define-key 'normal jot-mode-map "g j" jot-insert)

;;; A hook: say how many jots a buffer in jot-mode has when it is saved.

(define (report-jots)
  (when jot-mode
    (message "%s jots in %s" (count-jots (buffer-text)) (buffer-name))))
(add-hook 'after-save-hook report-jots)

;;; Advice: jot-clear does nothing outside jot-mode.

(define (only-in-jot-mode . args)
  (or jot-mode
      (begin (message "jot-clear works in jot-mode") #f)))
(advice-add 'jot-clear :before-while only-in-jot-mode '((name . jot-only-in-mode)))
