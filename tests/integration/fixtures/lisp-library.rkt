#lang control
;; The control Lisp's library against the real core (decision 0139), for
;; tests/integration/tests/lisp_library.rs: searches the core answers, replace-match, lines,
;; text properties, overlays and timers.

;; Every "foo" of the buffer replaced by "bar"; says how many, and where point was left.
(define-command lib-replace-all "Replace every foo with bar."
  (goto-char (point-min))
  (let loop ([n 0])
    (if (re-search-forward "f\\(o+\\)" nil t)
        (begin (replace-match "b\\1r") (loop (1+ n)))
        (message "%d replaced, point %d" n (point)))))

;; The lines, as Emacs counts them, from the start of line 2.
(define-command lib-lines #:effect local "Say what the line functions answer."
  (goto-char (point-min))
  (forward-line 1)
  (message "%d %d %d %d %S %S"
           (line-beginning-position) (line-end-position) (line-number-at-pos)
           (count-lines (point-min) (point-max)) (bolp) (looking-at "TWO")))

;; Backward search and looking-back, from the end.
(define-command lib-backward #:effect local "Search backward from the end."
  (goto-char (point-max))
  (re-search-backward "o\\(.\\)")
  (message "%d %s %S" (point) (match-string 1) (looking-back "TW" (point-min))))

;; A face on the first word, an overlay on the second line.
(define lib-overlay #f "The overlay lib-mark made.")
(define-command lib-mark "Put a face and an overlay on the text."
  (put-text-property 1 4 'face 'font-lock-keyword-face)
  (goto-char (point-min))
  (forward-line 1)
  (set! lib-overlay (make-overlay (line-beginning-position) (line-end-position)))
  (overlay-put lib-overlay 'face 'warning)
  (message "overlay %d %d" (overlay-start lib-overlay) (overlay-end lib-overlay)))
(define-command lib-overlay-where #:effect local "Say where the overlay is now."
  (message "overlay %S %S" (overlay-start lib-overlay) (overlay-end lib-overlay)))

;; A timer that inserts once, a second after.
(define-command lib-timer #:effect local "Insert a mark in a second."
  (run-with-timer 0.2 nil (lambda () (insert "[timer]"))))

;; A face of the init file's own (decision 0149): a theme colour on light and dark alike,
;; bold, over the keyword face.
(defface lib-face '((t :foreground "error" :weight bold :inherit font-lock-keyword-face))
  "The library test's face.")
