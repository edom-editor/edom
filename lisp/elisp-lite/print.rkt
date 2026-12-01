#lang racket/base
;; The Elisp printer (`prin1`, `princ`) and `format`.

(require racket/string
         racket/list
         racket/math
         "core.rkt"
         "read.rkt")

(provide (protect-out el-print
         prin1-to-string
         princ-to-string
         float->string
         el-format
         error-message-string))

;; ---------------------------------------------------------------------------------------------
;; Floats

(define (digits->string n) (number->string n))

;; %e with `prec` digits after the point. Returns (values digit-string exponent) where the
;; digit string has prec+1 digits.
(define (sci-digits x prec)
  (define r (inexact->exact (abs x)))
  (cond
    [(zero? r) (values (make-string (add1 prec) #\0) 0)]
    [else
     (define e0 (let loop ([e (inexact->exact (floor (/ (log (exact->inexact r)) (log 10))))])
                  (cond [(< r (expt 10 e)) (loop (sub1 e))]
                        [(>= r (expt 10 (add1 e))) (loop (add1 e))]
                        [else e])))
     (define (scaled e) (round (/ r (expt 10 (- e prec)))))
     (define s (scaled e0))
     (if (>= s (expt 10 (add1 prec)))
         (values (digits->string (scaled (add1 e0))) (add1 e0))
         (values (digits->string s) e0))]))

(define (format-e x prec [upper? #f] [alt? #f])
  (define-values (ds e) (sci-digits x prec))
  (string-append (if (or (< x 0.0) (eqv? x -0.0)) "-" "")
                 (substring ds 0 1)
                 (if (or (> prec 0) alt?) "." "")
                 (substring ds 1)
                 (if upper? "E" "e")
                 (if (< e 0) "-" "+")
                 (let ([a (number->string (abs e))]) (if (< (string-length a) 2) (string-append "0" a) a))))

(define (format-f x prec [alt? #f])
  (define r (inexact->exact (abs x)))
  (define s (number->string (round (* r (expt 10 prec)))))
  (define padded (if (<= (string-length s) prec)
                     (string-append (make-string (- (add1 prec) (string-length s)) #\0) s)
                     s))
  (define split (- (string-length padded) prec))
  (string-append (if (or (< x 0.0) (eqv? x -0.0)) "-" "")
                 (substring padded 0 split)
                 (if (or (> prec 0) alt?) "." "")
                 (substring padded split)))

(define (strip-zeros s)
  (define m (regexp-match #rx"^([^e]*)(e.*)?$" s))
  (define mant (cadr m))
  (define stripped (if (regexp-match? #rx"\\." mant)
                       (regexp-replace #rx"\\.?0*$" mant "")
                       mant))
  (string-append stripped (or (caddr m) "")))

(define (format-g x prec [upper? #f] [alt? #f])
  (define p (if (zero? prec) 1 prec))
  (define-values (ds e) (sci-digits x (sub1 p)))
  (define s (if (and (< e p) (>= e -4))
                (format-f x (- p 1 e) alt?)
                (format-e x (sub1 p) #f alt?)))
  (define out (if alt? s (strip-zeros s)))
  (if upper? (string-upcase out) out))

(define (special-float x)
  (cond [(eqv? x +inf.0) "1.0e+INF"]
        [(eqv? x -inf.0) "-1.0e+INF"]
        [(not (= x x)) "0.0e+NaN"]
        [else #f]))

;; Shortest representation that reads back as the same float, in Emacs's style.
(define (float->string x)
  (or (special-float x)
      (let loop ([prec 15])
        (define s (format-g x prec))
        (if (or (= prec 17) (eqv? (exact->inexact (string->number* s)) (exact->inexact x)))
            (if (regexp-match? #rx"[.e]" s) s (string-append s ".0"))
            (loop (add1 prec))))))

(define (string->number* s)
  (or (string->number (regexp-replace #rx"e\\+" s "e") 10 'number-or-false 'decimal-as-exact) 0))

;; ---------------------------------------------------------------------------------------------
;; Printer

(define (symbol-needs-escape? c)
  (or (char-whitespace? c)
      (memv c '(#\( #\) #\[ #\] #\" #\' #\; #\` #\, #\\ #\? #\#))))

(define (print-symbol-name name out)
  (cond
    [(string=? name "") (write-string "##" out)]
    [else
     (when (or (regexp-match? #px"^[+-]?[0-9]+\\.?$" name)
               (regexp-match? #px"^[+-]?(?:[0-9]+\\.[0-9]+|\\.[0-9]+|[0-9]+)(?:[eE][+-]?[0-9]+)?$" name))
       (write-char #\\ out))
     (for ([c (in-string name)] [i (in-naturals)])
       (when (and (symbol-needs-escape? c)
                  (not (and (memv c '(#\? #\#)) (> i 0))))
         (write-char #\\ out))
       (write-char c out))]))

(define quote-prefixes
  (list (cons 'quote "'") (cons 'function "#'")
        (cons bq-symbol "`") (cons unquote-symbol ",") (cons splice-symbol ",@")))

(define (el-print v out escape?)
  (define budget 2000000)
  (define escape-newlines?
    (let ([v (cell-value (sym-cell 'print-escape-newlines))])
      (and (not (eq? v unbound)) (truthy? v))))
  (define (spend!)
    (set! budget (sub1 budget))
    (when (< budget 0) (signal 'circular-list '())))
  (let pr ([v v])
    (spend!)
    (cond
      [(null? v) (write-string "nil" out)]
      [(symbol? v)
       (if escape?
           (print-symbol-name (symbol->string v) out)
           (write-string (symbol->string v) out))]
      [(string? v)
       (cond [escape?
              (write-char #\" out)
              (for ([c (in-string v)])
                (cond [(and escape-newlines? (char=? c #\newline)) (write-string "\\n" out)]
                      [(and escape-newlines? (char=? c #\page)) (write-string "\\f" out)]
                      [else
                       (when (or (char=? c #\") (char=? c #\\)) (write-char #\\ out))
                       (write-char c out)]))
              (write-char #\" out)]
             [else (write-string v out)])]
      [(exact-integer? v) (write-string (number->string v) out)]
      [(flonum? v) (write-string (float->string v) out)]
      [(pair? v)
       (cond
         [(and (pair? (cdr v)) (null? (cddr v)) (symbol? (car v)) (assq (car v) quote-prefixes))
          => (lambda (p) (write-string (cdr p) out) (pr (cadr v)))]
         [else
          (write-char #\( out)
          (let loop ([v v])
            (pr (car v))
            (define d (cdr v))
            (cond [(null? d) (void)]
                  [(pair? d) (spend!) (write-char #\space out) (loop d)]
                  [else (write-string " . " out) (pr d)]))
          (write-char #\) out)])]
      [(vector? v)
       (write-char #\[ out)
       (for ([x (in-vector v)] [i (in-naturals)])
         (unless (zero? i) (write-char #\space out))
         (pr x))
       (write-char #\] out)]
      [(el-record? v)
       (write-string "#s(" out)
       (for ([x (in-vector (el-record-slots v))] [i (in-naturals)])
         (unless (zero? i) (write-char #\space out))
         (pr x))
       (write-char #\) out)]
      [(hash? v)
       (write-string "#s(hash-table test " out)
       (write-string (cond [(hash-eq? v) "eq"] [(hash-eqv? v) "eql"] [else "equal"]) out)
       (unless (zero? (hash-count v))
         (write-string " data (" out)
         (for ([(k x) (in-hash v)] [i (in-naturals)])
           (unless (zero? i) (write-char #\space out))
           (pr k) (write-char #\space out) (pr x))
         (write-string ")" out))
       (write-string ")" out)]
      [(procedure? v)
       (define info (procedure-info v))
       (cond [info (write-string (format "#<function ~a>" (let ([n (fn-info-name info)])
                                                            (if (null? n) "lambda" n)))
                                 out)]
             [else
              (define name (format "~a" (or (object-name v) "anonymous")))
              ;; Closures made by the compiler are named after its source location.
              (write-string (if (regexp-match? #rx"compile[.]rkt" name)
                                "#<function>"
                                (format "#<subr ~a>" name))
                            out)])]
      [(eq? v #t) (write-string "t" out)]
      [(eq? v #f) (write-string "nil" out)]
      [(char? v) (write-string (number->string (char->integer v)) out)]
      [(truthy? (funcall 'bufferp v))
       (define name (funcall 'buffer-name v))
       (write-string (if (string? name) (format "#<buffer ~a>" name) "#<killed buffer>") out)]
      [else (write-string (format "#<racket ~s>" v) out)])))

(define (prin1-to-string v)
  (define out (open-output-string))
  (el-print v out #t)
  (get-output-string out))

(define (princ-to-string v)
  (if (string? v)
      v
      (let ([out (open-output-string)])
        (el-print v out #f)
        (get-output-string out))))

;; ---------------------------------------------------------------------------------------------
;; format

(define format-spec-rx
  #px"^%(?:([0-9]+)\\$)?([-+ #0]*)([0-9]+)?(?:\\.([0-9]*))?(.)")

(define (pad s width left? [ch #\space])
  (define n (string-length s))
  (cond [(or (not width) (>= n width)) s]
        [left? (string-append s (make-string (- width n) #\space))]
        [else (string-append (make-string (- width n) ch) s)]))

;; Zero padding goes between the sign and the digits.
(define (pad-number s width left? zero?)
  (cond [(and zero? (not left?) width (< (string-length s) width))
         (define signed? (and (> (string-length s) 0) (memv (string-ref s 0) '(#\- #\+ #\space))))
         (define sign (if signed? (substring s 0 1) ""))
         (define body (if signed? (substring s 1) s))
         (string-append sign (make-string (- width (string-length s)) #\0) body)]
        [else (pad s width left?)]))

(define (el-format fmt args)
  (unless (string? fmt) (wrong-type 'stringp fmt))
  (define out (open-output-string))
  (define n (string-length fmt))
  (define arg-vec (list->vector (list-copy* args)))
  (define next-arg 0)
  (let loop ([i 0])
    (when (< i n)
      (define c (string-ref fmt i))
      (cond
        [(not (char=? c #\%)) (write-char c out) (loop (add1 i))]
        [else
         (define m (regexp-match format-spec-rx fmt i))
         (unless m (el-error "Format string ends in middle of format specifier"))
         (define field (and (list-ref m 1) (string->number (list-ref m 1))))
         (define flags (list-ref m 2))
         (define width (and (list-ref m 3) (string->number (list-ref m 3))))
         (define prec (and (list-ref m 4) (or (string->number (list-ref m 4)) 0)))
         (define conv (string-ref (list-ref m 5) 0))
         (define left? (and (memv #\- (string->list flags)) #t))
         (define zero? (and (memv #\0 (string->list flags)) #t))
         (define plus? (and (memv #\+ (string->list flags)) #t))
         (define space? (and (memv #\space (string->list flags)) #t))
         (define alt? (and (memv #\# (string->list flags)) #t))
         (define (take-arg!)
           (when field (set! next-arg (sub1 field)))
           (unless (< next-arg (vector-length arg-vec))
             (el-error "Not enough arguments for format string"))
           (begin0 (vector-ref arg-vec next-arg) (set! next-arg (add1 next-arg))))
         (define (sign x s)
           (cond [(and (> (string-length s) 0) (char=? (string-ref s 0) #\-)) s]
                 [plus? (string-append "+" s)]
                 [space? (string-append " " s)]
                 [else s]))
         (define (number-arg)
           (define v (take-arg!))
           (unless (real? v) (el-error "Format specifier doesn't match argument type"))
           v)
         (define (int-arg)
           (define v (number-arg))
           (if (flonum? v)
               (if (or (infinite? v) (not (= v v)))
                   (signal 'overflow-error '())
                   (inexact->exact (truncate v)))
               v))
         (case conv
           [(#\%) (write-string (pad "%" width left?) out)]
           [(#\s #\S)
            (define v (take-arg!))
            (define s (if (char=? conv #\s) (princ-to-string v) (prin1-to-string v)))
            (define t (if (and prec (< prec (string-length s))) (substring s 0 prec) s))
            (write-string (pad t width left?) out)]
           [(#\d)
            (define v (int-arg))
            (write-string (pad-number (sign v (number->string v)) width left? zero?) out)]
           [(#\o #\x #\X)
            (define v (int-arg))
            (define radix (if (char=? conv #\o) 8 16))
            (define digits (number->string (abs v) radix))
            (define body (string-append (if (< v 0) "-" "")
                                        (if alt? (case conv [(#\o) "0"] [(#\x) "0x"] [else "0X"]) "")
                                        (if (char=? conv #\X) (string-upcase digits) digits)))
            (write-string (pad-number (sign v body) width left? zero?) out)]
           [(#\c)
            (define v (take-arg!))
            (unless (and (exact-integer? v) (or (<= 0 v #xD7FF) (<= #xE000 v #x10FFFF)))
              (el-error "Format specifier doesn't match argument type"))
            (write-string (pad (string (integer->char v)) width left?) out)]
           [(#\e #\f #\g #\E #\G)
            (define v (exact->inexact (number-arg)))
            (define p (or prec 6))
            (define s
              (or (let ([sp (special-float v)])
                    (and sp (cond [(not (= v v)) "nan"] [(> v 0) "inf"] [else "-inf"])))
                  (case conv
                    [(#\e) (format-e v p #f alt?)]
                    [(#\E) (format-e v p #t alt?)]
                    [(#\f) (format-f v p alt?)]
                    [(#\g) (format-g v p #f alt?)]
                    [else (format-g v p #t alt?)])))
            (write-string (pad-number (sign v s) width left? zero?) out)]
           [else (el-error "Invalid format operation %~a" conv)])
         (loop (+ i (string-length (car m))))])))
  (get-output-string out))

;; ---------------------------------------------------------------------------------------------
;; Error messages

(define (error-message-string sym data)
  (define msg (el-get sym 'error-message))
  (cond
    [(and (string? msg) (memq 'error (let ([cs (el-get sym 'error-conditions)]) (if (pair? cs) cs '())))
          (or (eq? sym 'error) (eq? sym 'user-error) (string=? msg ""))
          (pair? data) (string? (car data)))
     (car data)]
    [(and (eq? sym 'void-function) (pair? data) (null? (cdr data))
          ((unbox unsupported-reason-of) (car data)))
     => (lambda (reason)
          (string-append (if (string? msg) msg "peculiar error") ": "
                         (prin1-to-string (car data)) " (edom: " reason ")"))]
    [else
     (string-append
      (if (string? msg) msg "peculiar error")
      (if (pair? data)
          (string-append
           ": "
           (string-join (let loop ([d data])
                          (cond [(pair? d) (cons (prin1-to-string (car d)) (loop (cdr d)))]
                                [(null? d) '()]
                                [else (list (prin1-to-string d))]))
                        ", "))
          (if (null? data) "" (string-append ": " (prin1-to-string data)))))]))

(set-box! signal-message-formatter
          (lambda (sym data)
            (with-handlers ([(lambda (e) #t) (lambda (e) (format "~a" sym))])
              (error-message-string sym data))))
