#lang racket/base
;; Extra init file for edom-bench's `lisp-in-loop-typing` scenario (busy case).
;;
;; Defines `bench-churn`, a command that allocates for about 40 ms, and binds it to `C-c b`.
;; That is longer than the invoke budget, so the core moves it to the background and the bench
;; can type while the runtime allocates and collects.
;;
;; The bench passes this file to the runtime as `--init`, after `lisp/init/main.rkt`.

(require runtime/api)

(provide churn)

(define churn-ms 40)

;; Allocate until `ms` milliseconds have passed. Most of it is garbage at once; a rotating set
;; of vectors stays live for a while so that older generations fill up too.
(define (churn [ms churn-ms])
  (define deadline (+ (current-inexact-milliseconds) ms))
  (define keep (make-vector 256 #f))
  (let loop ([i 0])
    (when (< (current-inexact-milliseconds) deadline)
      (vector-set! keep (modulo i 256) (make-vector 2048 i))
      (vector-set! keep (modulo (+ i 128) 256) (build-list 512 (lambda (j) (cons i j))))
      (loop (add1 i))))
  (void))

(register-command! "bench-churn" 'pure
                   "Allocate garbage for about 40 ms (edom-bench only)."
                   "bench/lisp/busy.rkt" 27
                   (lambda () (churn)))
(bind-key! "global" "C-c b" "bench-churn")

(module+ test
  (require rackunit)
  (define started (current-inexact-milliseconds))
  (churn 5)
  (check-true (>= (- (current-inexact-milliseconds) started) 5))
  (check-equal? (command-effect (lookup-command "bench-churn")) 'pure)
  (check-not-false (member '("global" "C-c b" "bench-churn") (recorded-bindings))))
