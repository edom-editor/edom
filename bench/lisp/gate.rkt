#lang racket/base
;; Extra init file for edom-bench's latency-gate scenarios (decision 0115).
;;
;; - `advice-hooks`: `forward-char` (a native command) and `upcase-word-at-point` (a Lisp command)
;;   advised, and `bench-watch`, which adds functions to the current buffer's own
;;   `post-command-hook` and `after-change-functions`, as a mode would.
;; - `progress`: `bench-progress` (C-c p) runs for about a second in the background,
;;   updating a progress reporter every 2 ms and allocating as it goes, so the mode line's
;;   job segment changes while the owner types.
;;
;; The bench passes this file to the runtime as `--init`, after `lisp/init/main.rkt`.

(require runtime/api
         (only-in runtime/wire [hook-changes transaction-changes]))

(provide watched changes progress-steps)

;; ----- advice ------------------------------------------------------------------------------

;; Around a native command: runs it once, as defined, so the motion is what it was.
(define (around-forward orig . args) (apply orig args))
(advice-add 'forward-char ':around around-forward)

;; Before and after a Lisp command.
(define advised 0)
(define (count-advised . _) (set! advised (add1 advised)))
(advice-add 'upcase-word-at-point ':before count-advised)
(advice-add 'upcase-word-at-point ':after count-advised)

;; ----- local hooks -------------------------------------------------------------------------

;; What the local hooks saw: commands that ran, and the changes the transactions made.
(define watched 0)
(define changes 0)

;; A post-command function as a mode's would be: it looks at the buffer it is given.
(define (note-command . _)
  (set! watched (add1 watched))
  (void (format "~a commands" watched)))

(define (note-change txn)
  (set! changes (+ changes (transaction-changes txn))))

(register-command! "bench-watch" 'local
                   "Watch this buffer: local post-command-hook and after-change-functions."
                   "bench/lisp/gate.rkt" 44
                   (lambda ()
                     (add-hook 'post-command-hook note-command #f #t)
                     (add-hook 'after-change-functions note-change #f #t)))

;; ----- progress ----------------------------------------------------------------------------

(define progress-steps 500)
(define progress-interval 0.002)

;; `make-progress-reporter` and `progress-reporter-update` of the control Lisp, as it sends
;; them (lisp/control/main.rkt).
(define (report id value)
  (run-command "progress-reporter-update" id "Bench progress" 0 progress-steps value))

(define next-reporter 1000)

(register-command! "bench-progress" 'pure
                   "Report progress for about a second (edom-bench only)."
                   "bench/lisp/gate.rkt" 64
                   (lambda ()
                     (set! next-reporter (add1 next-reporter))
                     (define id next-reporter)
                     (define keep (make-vector 64 #f))
                     (for ([i (in-range progress-steps)])
                       (vector-set! keep (modulo i 64) (build-list 256 (lambda (j) (cons i j))))
                       (report id i)
                       (sleep progress-interval))
                     (run-command "progress-reporter-done" id)))
(bind-key! "global" "C-c p" "bench-progress")

(module+ test
  (require rackunit)
  (check-equal? (command-effect (lookup-command "bench-watch")) 'local)
  (check-equal? (command-effect (lookup-command "bench-progress")) 'pure)
  (check-not-false (member '("global" "C-c p" "bench-progress") (recorded-bindings))))
