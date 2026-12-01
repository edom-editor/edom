#lang control
;; Prompts that return their answer, interactive arguments, advice's other combinators and
;; depth, choices read back as symbols and lighters (decisions 0075 to 0079), for
;; tests/integration/tests/lisp_prompts.rs.

;; ----- prompts --------------------------------------------------------------------------

;; Edits before and after the prompt: one undo step.
(define-command gap-ask "Ask a name, and put it in brackets."
  (insert "[")
  (define name (read-string "Name: " "A"))
  (insert name "]"))
(keymap-set global-map "C-c q" gap-ask)

;; C-g at the prompt is quit, which condition-case catches.
(define-command gap-careful "Ask, and say so when the owner quits."
  (condition-case e
      (insert (read-string "Careful: "))
    (quit (insert "(quit)"))))
(keymap-set global-map "C-c k" gap-careful)

;; Another Lisp command, to run while a prompt waits.
(define-command gap-shout "Insert a shout." (insert "!"))
(keymap-set global-map "C-c !" gap-shout)

(define-command gap-confirm "Ask y or n, yes or no, and a number."
  (insert (format "%s %s %s" (y-or-n-p "Sure? ") (yes-or-no-p "Really? ")
                  (read-number "Count: " 3))))
(keymap-set global-map "C-c y" gap-confirm)

(define-command gap-pick "Pick one."
  (insert (completing-read "Pick: " '("alpha" beta ("gamma" "the third")) nil t)))
(keymap-set global-map "C-c p" gap-pick)

;; Arguments read as Emacs's interactive says, or given.
(define-command (gap-greet name times) #:interactive "sWho: \nnTimes: "
  "Greet NAME, TIMES times."
  (insert (string-join (for-each-time times name) ",")))
(define (for-each-time n s) (if (<= n 0) '() (cons s (for-each-time (- n 1) s))))

(define-command gap-pure #:effect pure "May not ask." (read-string "No: "))
(keymap-set global-map "C-c 0" gap-pure)

;; ----- advice ---------------------------------------------------------------------------

(define (gap-value) 5)
(define order '())
(define (note-outer . args) (set! order (cons 'outer order)) #t)
(define (note-inner . args) (set! order (cons 'inner order)) #t)
(advice-add 'gap-value :before-while note-inner '((depth . 100)))
(advice-add 'gap-value :before-while note-outer '((depth . -100)))
(advice-add 'gap-value :filter-return (lambda (v) (* v 10)))
(define (gap-sum a b) (+ a b))
(advice-add 'gap-sum :filter-args (lambda (args) (map add1 args)))
(define (gap-never) (insert "never"))
(advice-add 'gap-never :before-until (lambda () "stopped"))
(define (gap-maybe) #f)
(advice-add 'gap-maybe :after-until (lambda () "after"))

(define-command gap-advised "Insert what the advised functions return."
  (insert (format "%s %s %s %s %s" (gap-value) (reverse order) (gap-sum 1 2) (gap-never)
                  (gap-maybe))))
(keymap-set global-map "C-c v" gap-advised)

;; A native command under :before-while: it runs only when the advice says so.
(define gate #f)
(advice-add 'forward-char :before-while (lambda args gate))
(define-command gap-open-gate #:effect local "Let forward-char run." (set! gate #t))
(keymap-set global-map "C-c o" gap-open-gate)

;; ----- settings and modes ----------------------------------------------------------------

(define-setting gap-style 'plain "A style." #:type (choice plain fancy))
(define-command gap-styles "Insert the settings' values as Lisp reads them."
  (insert (format "%S %S" gap-style (symbol-value 'display-line-numbers-type))))
(keymap-set global-map "C-c 5" gap-styles)

(define-minor-mode gap-mode "A mode with a lighter." #:lighter " Gap")

(define-command gap-message "Insert what message returns."
  (insert (message "said %s" 1)))
(keymap-set global-map "C-c m" gap-message)
