#lang control
;; Advice, major modes, local hooks and other buffers from Lisp (decisions 0060 to 0063),
;; for tests/integration/tests/emacs_pieces.rs.

(define-package toy-pieces
  #:version "0.1"
  #:description "Advice, major modes and local hooks for the integration tests")

;; ----- advice ---------------------------------------------------------------------------

;; forward-char, a native command, goes twice as far.
(define (twice orig . args)
  (apply orig args)
  (apply orig args))
(advice-add 'forward-char :around twice)

(define-command toy-unadvise #:effect local
  "Take the advice off forward-char."
  (advice-remove 'forward-char twice))
(keymap-set global-map "C-c a" toy-unadvise)

;; A Lisp command between two pieces of advice.
(define-command toy-hello #:effect reversible
  "Insert hello."
  (insert "hello"))
(define (open-angle . _) (insert "<"))
(define (close-angle . _) (insert ">"))
(advice-add 'toy-hello :before open-angle)
(advice-add 'toy-hello :after close-angle)
(keymap-set global-map "C-c 1" toy-hello)

;; backward-char moves point only (local): an override that edits is refused.
(define (scribble . _) (insert "scribbled"))
(advice-add 'backward-char :override scribble)

;; A function of this Lisp, advised.
(define (toy-greeting) "hi")
(advice-add 'toy-greeting :around (lambda (orig) (string-append (orig) "!")))
(define-command toy-greet #:effect reversible
  "Insert the greeting."
  (insert (toy-greeting)))
(keymap-set global-map "C-c g" toy-greet)

;; ----- major modes ----------------------------------------------------------------------

(define-derived-mode toy-mode text-mode "Toy"
  "A mode for toys."
  #:keymap toy-mode-map
  (insert "[toy]")
  ;; Part of turning the mode on (decision 0078), so it may set the buffer's own values.
  (setq-local fill-column 33))
(define-derived-mode toy-child-mode toy-mode "A child of toy-mode.")
(keymap-set toy-mode-map "C-c y" toy-hello)
(add-to-list 'auto-mode-alist '("\\.toy\\'" . toy-mode))

(define-command toy-which-mode #:effect reversible
  "Insert the major mode and whether it derives from text-mode."
  (insert (format "%s %s" major-mode (derived-mode-p 'prog-mode 'text-mode))))
(keymap-set global-map "C-c 2" toy-which-mode)

;; ----- local hooks ----------------------------------------------------------------------

(define kills '())
(define (note-kill buffer) (set! kills (cons buffer kills)))

(define-command toy-watch-kill #:effect local
  "Note when this buffer is killed: a hook local to it."
  (add-hook 'kill-buffer-hook note-kill #f #t))
(keymap-set global-map "C-c w" toy-watch-kill)

(define-command toy-kills #:effect reversible
  "Insert how many watched buffers were killed."
  (insert (number->string (length kills))))
(keymap-set global-map "C-c 3" toy-kills)

;; ----- other buffers --------------------------------------------------------------------

;; Write to *toy-log* without showing it, keeping its point, and to this buffer.
(define-command toy-stamp #:effect reversible
  "Log a stamp at the start of *toy-log* and say so here."
  (with-current-buffer "*toy-log*"
    (save-excursion
      (goto-char (point-min))
      (insert "stamp\n")))
  (insert "stamped"))
(keymap-set global-map "C-c 4" toy-stamp)
