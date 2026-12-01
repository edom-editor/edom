#lang racket/base
;; The types of the wire's data and of the operations' arguments (docs/reference/protocol.md
;; §3, §7): what wire.rkt checks a datum against, and what the encoders generated from the
;; catalogue (gen/ops.rkt, decision 0183) check their arguments with.

(provide (protect-out max-nesting-depth
         int-min
         int-max
         wire-integer?
         wire-symbol?
         datum-problem
         wire-datum?
         wire-value?
         check
         uint?
         uint-or-nil?
         string-or-false?
         string-list?
         element-match?
         node-ref?
         node-content
         index-or-nil))

;; Lists may nest this deep (a top-level datum is depth 0). Same limit as the Rust reader.
(define max-nesting-depth 128)

;; ---------------------------------------------------------------------------------------------
;; The subset

(define int-min (- (expt 2 63)))
(define int-max (sub1 (expt 2 63)))

(define (wire-integer? v) (and (exact-integer? v) (<= int-min v int-max)))

(define (symbol-string? s)
  (define n (string-length s))
  (and (positive? n)
       (char<=? #\a (string-ref s 0) #\z)
       (for/and ([c (in-string s 1)])
         (or (char<=? #\a c #\z) (char<=? #\0 c #\9) (char=? c #\-)))))

(define (wire-symbol? v) (and (symbol? v) (symbol-string? (symbol->string v))))

;; Why `v` is not a wire datum, or #f if it is one. As in the Rust reader, the depth limit
;; applies to every datum, atoms included.
(define (datum-problem v [depth 0])
  (cond
    [(> depth max-nesting-depth) "nesting too deep"]
    [(string? v) #f]
    [(boolean? v) #f]
    [(exact-integer? v) (and (not (wire-integer? v)) (format "integer out of range: ~a" v))]
    [(symbol? v) (and (not (wire-symbol? v)) (format "not a protocol symbol: ~s" v))]
    [(null? v) #f]
    [(pair? v)
     (let loop ([v v])
       (cond
         [(null? v) #f]
         [(pair? v) (or (datum-problem (car v) (add1 depth)) (loop (cdr v)))]
         [else "dotted pair"]))]
    [else (format "not in the wire subset: ~e" v)]))

(define (wire-datum? v) (not (datum-problem v)))

;; A VALUE of section 4: like a datum but without symbols.
(define (wire-value? v)
  (cond
    [(or (string? v) (boolean? v)) #t]
    [(exact-integer? v) (wire-integer? v)]
    [(list? v) (and (wire-datum? v) (andmap wire-value? v))]
    [else #f]))

(define (check who pred what v)
  (unless (pred v) (raise-argument-error who what v)))

(define (uint? v) (and (exact-nonnegative-integer? v) (<= v int-max)))

(define (uint-or-nil? v) (or (null? v) (uint? v)))

(define (string-or-false? v) (or (not v) (string? v)))

(define (string-list? v) (and (list? v) (andmap string? v)))

;; The `MATCH` of an `elements` query: `(role "name" ...)` or `(tag "name" ...)`.
(define (element-match? v)
  (and (pair? v) (list? v) (memq (car v) '(role tag)) (andmap string? (cdr v)) #t))

;; A node named in an operation: a node id, or `(new K)` for the node that the K-th
;; `insert-node` of the same batch created (0-based).
(define (node-ref? v)
  (or (uint? v)
      (and (list? v) (= (length v) 2) (eq? (car v) 'new) (uint? (cadr v)))))

;; The wire form of a subtree to insert. `spec` is a string (a text leaf), `(text "...")`, or
;; `(element "name" (("attr" "value") ...) child ...)` with children that are specs.
(define (node-content spec)
  (define (bad) (raise-argument-error 'node-content "node content" spec))
  (let loop ([spec spec])
    (cond
      [(string? spec) `(text ,spec)]
      [(and (list? spec) (= (length spec) 2) (eq? (car spec) 'text) (string? (cadr spec))) spec]
      [(and (list? spec) (>= (length spec) 3) (eq? (car spec) 'element) (string? (cadr spec))
            (list? (caddr spec))
            (andmap (lambda (a) (and (list? a) (= (length a) 2) (andmap string? a))) (caddr spec)))
       `(element ,(cadr spec) ,(caddr spec) ,@(map loop (cdddr spec)))]
      [else (bad)])))

(define (index-or-nil who index)
  (check who (lambda (v) (or (not v) (uint? v))) "index or #f" index)
  (or index '()))
