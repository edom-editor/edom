#lang control
;; A command defined in the control Lisp, on a key a user may bind (decision 0129).

(define-command upcase-word-at-point
  #:effect reversible
  "Convert the word at point, or else the next word, to upper case. With a count N, convert N words."
  ;; The first word is the one point is in or right after, or else the next word. Each further
  ;; word is the next one after the word just converted, however far away. Point ends after the
  ;; last word converted. If fewer than N words remain, the ones there are get converted. A
  ;; count of zero or less does nothing. The whole command is one undo step.
  (let loop ([word (word-at (point))]
             [n (prefix-numeric-value)])
    (when (and word (> n 0))
      (let* ([start (first word)]
             [end (second word)]
             [text (third word)]
             [upper (string-upcase text)])
        (cond
          [(string=? upper text) (goto-char end)]
          [else
           (delete-region start end)
           (goto-char start)
           (insert upper)])
        (when (> n 1)
          ;; Upper-casing can change the length (ß becomes SS), so continue from point.
          (let* ([next (scan-forward (lambda (c) (not (word-char? c))) (point))]
                 [word (word-at next)])
            ;; At the end of the buffer `word-at` finds the word before `next` again.
            (when (and word (>= (first word) next))
              (loop word (sub1 n)))))))))

(keymap-set global-map "C-c u" upcase-word-at-point)
