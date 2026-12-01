#lang racket/base
;; The runtime's descriptor limit (spec/lisp/runtime.md#R99): a GUI application on macOS
;; starts with a soft limit of 256 open files, which the runtime inherits; it raises its own
;; to 4,096 (or the hard limit, if lower) at start, before anything is loaded.

(require ffi/unsafe)

(provide (protect-out raise-descriptor-limit! descriptor-limit))

;; RLIMIT_NOFILE on macOS and the BSDs.
(define rlimit-nofile 8)
(define wanted 4096)

(define-cstruct _rlimit ([cur _uint64] [max _uint64]))

(define libc (ffi-lib #f))
(define getrlimit (get-ffi-obj "getrlimit" libc (_fun _int _rlimit-pointer -> _int)))
(define setrlimit (get-ffi-obj "setrlimit" libc (_fun _int _rlimit-pointer -> _int)))

;; The soft and hard limits, or #f.
(define (descriptor-limit)
  (define r (make-rlimit 0 0))
  (and (zero? (getrlimit rlimit-nofile r))
       (cons (rlimit-cur r) (rlimit-max r))))

;; Raise the soft limit to `wanted`, or the hard limit if lower. Returns the soft limit then,
;; or #f when it cannot be read; a refusal leaves it as it was.
(define (raise-descriptor-limit!)
  (define r (make-rlimit 0 0))
  (cond
    [(not (zero? (getrlimit rlimit-nofile r))) #f]
    [else
     (define target (min wanted (rlimit-max r)))
     (when (< (rlimit-cur r) target)
       (set-rlimit-cur! r target)
       (setrlimit rlimit-nofile r))
     (car (descriptor-limit))]))

(module+ test
  (require rackunit)
  ;; spec: lisp/runtime#R99
  (test-case "the soft limit is raised to 4096, or the hard limit"
    (define got (raise-descriptor-limit!))
    (define limits (descriptor-limit))
    (check-equal? got (car limits))
    (check-true (>= (car limits) (min wanted (cdr limits))))))
