#lang racket/base
;; The "trivial command" both transports call, plus helpers for the GC and error probes.
;; Loaded in-process by the embedded runtime and required by server.rkt in the subprocess.

(provide upcase
         frame-text->reply-text
         safe-div
         unsafe-div
         build-heap!
         drop-heap!
         churn
         gc-major
         gc-minor
         heap-bytes
         gc-ms
         sleep-ms
         spawn-ticker!
         ticker-count
         spin-ms)

;; string -> string. The in-process "native values" path calls this directly.
(define (upcase s) (string-upcase s))

;; One protocol-style request `(upcase "text")` -> `(ok "TEXT")`, as s-expression text.
;; This is everything the subprocess does per request except the socket I/O.
(define (frame-text->reply-text text)
  (define msg (read (open-input-string text)))
  (define reply
    (if (and (pair? msg) (eq? (car msg) 'upcase) (pair? (cdr msg)) (string? (cadr msg)))
        (list 'ok (string-upcase (cadr msg)))
        (list 'error "bad-message" text)))
  (define out (open-output-string))
  (write reply out)
  (get-output-string out))

;; racket_apply must not see an escape. safe-div catches; unsafe-div lets the exception out.
(define (safe-div a b)
  (with-handlers ([exn:fail? (lambda (e) (exn-message e))])
    (number->string (quotient a b))))
(define (unsafe-div a b) (quotient a b))

;; GC probes. `retained` keeps a live heap so a major collection has something to trace.
(define retained #f)
(define (build-heap! n)
  (set! retained (for/vector #:length n ([i (in-range n)]) (list i (make-string 8 #\a))))
  (vector-length retained))
(define (drop-heap!) (set! retained #f) 0)
(define (churn n)
  (for/fold ([acc 0]) ([i (in-range n)])
    (+ acc (string-length (string-append "abc" (number->string i))))))
(define (gc-major) (collect-garbage 'major) 0)
(define (gc-minor) (collect-garbage 'minor) 0)
(define (heap-bytes) (current-memory-use))
(define (gc-ms) (current-gc-milliseconds))

;; Scheduling probe: a Racket green thread that counts. Does it advance while the host is not
;; inside racket_apply?
(define ticks 0)
(define (spawn-ticker!)
  (thread (lambda () (let loop () (set! ticks (add1 ticks)) (sleep 0.001) (loop))))
  0)
(define (ticker-count) ticks)
(define (spin-ms ms)
  (define end (+ (current-inexact-milliseconds) ms))
  (let loop () (when (< (current-inexact-milliseconds) end) (sleep 0) (loop)))
  0)
(define (sleep-ms ms) (sleep (/ ms 1000.0)) 0)
