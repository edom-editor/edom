#lang racket/base
;; The control Lisp's conditions, Emacs's (manual, "Standard Errors" and "Error Symbols"):
;; what `condition-case` matches a raised value against. An error the library signals by
;; name (`user-error`, `search-failed`, `invalid-regexp`, ...) is an `exn:fail:condition`
;; carrying its symbol; an exception of Racket's or of the core is given the symbol Emacs
;; would signal for it (`exn-condition`). Each symbol's conditions are itself and its
;; parents', as Emacs's `error-conditions` property lists them.

(require racket/string
         "../runtime/error.rkt")

(provide (struct-out exn:fail:condition)
         signal-condition
         condition-symbols
         exn-condition
         exn-conditions)

;; An error signalled with an Emacs error symbol. A subtype of exn:fail:user, so it reaches
;; the core as any `error` does (kind control-error).
(struct exn:fail:condition exn:fail:user (symbol))

;; Raise error SYMBOL with MESSAGE.
(define (signal-condition symbol message)
  (raise (exn:fail:condition message (current-continuation-marks) symbol)))

;; Each error symbol and its parent; every chain ends at `error`, except `quit`'s.
(define parents
  (hasheq 'error #f
          'quit #f
          'user-error 'error
          'args-out-of-range 'error
          'arith-error 'error
          'overflow-error 'arith-error
          'range-error 'arith-error
          'domain-error 'arith-error
          'beginning-of-buffer 'error
          'end-of-buffer 'error
          'buffer-read-only 'error
          'text-read-only 'buffer-read-only
          'invalid-function 'error
          'invalid-regexp 'error
          'search-failed 'error
          'setting-constant 'error
          'void-function 'error
          'void-variable 'error
          'wrong-number-of-arguments 'error
          'wrong-type-argument 'error
          'file-error 'error
          'file-missing 'file-error
          'file-already-exists 'file-error
          'permission-denied 'file-error))

;; SYMBOL's conditions, nearest first: (SYMBOL PARENT ... error). A symbol Emacs does not
;; define here is a child of `error`, as `define-error` makes one by default.
(define (condition-symbols symbol)
  (let loop ([s symbol] [acc '()])
    (define p (hash-ref parents s 'none))
    (cond
      [(memq s acc) (reverse acc)]
      [(eq? p 'none) (reverse (cons 'error (cons s acc)))]
      [(not p) (reverse (cons s acc))]
      [else (loop p (cons s acc))])))

;; The error symbol of raised value V, or #f for a value that is not an exn:fail (only `t`
;; catches those).
(define (exn-condition v)
  (cond
    [(exn:fail:condition? v) (exn:fail:condition-symbol v)]
    [(exn:fail:edom? v)
     (case (exn:fail:edom-kind v)
       [("quit") 'quit]
       [("read-only") 'buffer-read-only]
       ;; control-language R78: the core's refusal of a regexp is `invalid-regexp`, as
       ;; the string functions' is.
       [("bad-input") (if (regexp-match? #rx"^Invalid regexp" (exn-message v))
                          'invalid-regexp
                          'error)]
       [else 'error])]
    [(exn:fail:contract:divide-by-zero? v) 'arith-error]
    [(exn:fail:contract:arity? v) 'wrong-number-of-arguments]
    [(exn:fail:contract:variable? v) 'void-variable]
    [(exn:fail:contract? v)
     (define m (exn-message v))
     (cond
       [(regexp-match? #rx"^application: not a procedure" m) 'invalid-function]
       [(regexp-match? #rx"index is out of range|index out of range|args out of range|index is too (small|large)" m)
        'args-out-of-range]
       [else 'wrong-type-argument])]
    [(exn:fail:filesystem:errno? v)
     (if (eqv? (car (exn:fail:filesystem:errno-errno v)) 2) 'file-missing 'file-error)]
    [(exn:fail:filesystem:exists? v) 'file-already-exists]
    [(exn:fail:filesystem? v)
     (if (string-contains? (exn-message v) "No such file or directory") 'file-missing 'file-error)]
    [(exn:fail? v) 'error]
    [else #f]))

;; The conditions of raised value V: its symbol's, or '() when it has none.
(define (exn-conditions v)
  (define s (exn-condition v))
  (if s (condition-symbols s) '()))
