#lang control
;;; commands.rkt --- small commands of my own, for docs/guide/02-configuring.md.

(define-command edit-init #:effect external
  "Visit my init file."
  (run-command 'find-file "~/.edom/init.rkt"))

(define (newline? c) (char=? c #\newline))

(define-command duplicate-line
  "Insert a copy of the current line below it."
  (define start (scan-backward (lambda (c) (not (newline? c)))))
  (define end (scan-forward (lambda (c) (not (newline? c)))))
  (define line (buffer-substring start end))
  (goto-char end)
  (insert "\n" line))

(define-command kill-buffer-ask #:effect local
  "Kill the current buffer, after asking."
  (when (y-or-n-p (format "Kill %s? " (buffer-name)))
    (run-command 'kill-current-buffer)))
