#lang racket/base
;; Emacs's `format` and the printed representations it uses, for the control Lisp
;; (decision 0131).
;;
;; (format STRING OBJECTS...): STRING with each %-directive replaced by the next object, as
;; the Emacs Lisp Reference Manual's "Formatting Strings" says:
;;   %s  the object as `princ` prints it: a string without quotes, a symbol's name
;;   %S  the object as `prin1` prints it: a string in quotes
;;   %d  an integer (a float is truncated)      %o, %x, %X  in octal, hex, HEX
;;   %c  a character (a character, or its code)  %f, %e, %g  a float
;;   %%  a percent sign
;; with Emacs's flags (`-`, `+`, space, `0`, `#`), field width and precision (`%-10s`,
;; `%05d`, `%.2f`, `%.3s`) and field numbers (`%1$s`). Racket's `~a` directives are not
;; directives here.
;;
;; Printing follows the control Lisp's truth model: `#f` and `'()` print as `nil`, `#t` as
;; `t`, a list as Emacs writes one, `(a "b" 3)`.

(require racket/string
         racket/math)

(provide emacs-format
         princ-string
         prin1-string)

;; How `princ` (%s) and `prin1` (%S) print V.
(define (princ-string v) (print-object v #f '()))
(define (prin1-string v) (print-object v #t '()))

;; PATH is the lists and vectors being printed around V, innermost first. A vector already
;; among them is printed as Emacs's `prin1` prints a cycle, `#N` with N its depth from the
;; outermost, so that a vector that contains itself prints and ends.
;; See spec/lisp/control-language#R84.
(define (print-object v quoted? path)
  (cond
    [(string? v) (if quoted? (quote-string v) v)]
    [(or (eq? v #f) (null? v)) "nil"]
    [(eq? v #t) "t"]
    [(symbol? v) (symbol->string v)]
    [(char? v) (if quoted? (format "?~a" v) (string v))]
    [(exact-integer? v) (number->string v)]
    [(real? v) (float-string v)]
    [(pair? v) (print-list v quoted? (cons v path))]
    [(vector? v)
     (define depth (depth-in-path v path))
     (if depth
         (format "#~a" depth)
         (let ([path (cons v path)])
           (string-append
            "["
            (string-join (for/list ([x (in-vector v)]) (print-object x quoted? path)) " ")
            "]")))]
    [(void? v) "nil"]
    [else (format "~a" v)]))

;; The depth of V in PATH from the outermost (0), or #f when it is not there.
(define (depth-in-path v path)
  (let loop ([p path] [i (length path)])
    (cond
      [(null? p) #f]
      [(eq? (car p) v) (sub1 i)]
      [else (loop (cdr p) (sub1 i))])))

(define (print-list v quoted? path)
  (let loop ([v v] [out '()])
    (cond
      [(null? v) (string-append "(" (string-join (reverse out) " ") ")")]
      [(pair? v) (loop (cdr v) (cons (print-object (car v) quoted? path) out))]
      [else (string-append "(" (string-join (reverse out) " ") " . "
                           (print-object v quoted? path) ")")])))

;; A string as Emacs's `prin1` writes it: in double quotes, `"` and `\` escaped.
(define (quote-string s)
  (string-append "\""
                 (regexp-replace* #rx"[\"\\\\]" s (lambda (m) (string-append "\\" m)))
                 "\""))

;; A float as Emacs prints one: always with a point or an exponent (`1.0`, `0.5`, `1e+100`).
(define (float-string x)
  (define f (exact->inexact x))
  (cond
    [(nan? f) "0.0e+NaN"]
    [(infinite? f) (if (> f 0) "1.0e+INF" "-1.0e+INF")]
    [else
     (define s (number->string f))
     (if (regexp-match? #rx"[.e]" s) s (string-append s ".0"))]))

(define (format-error fmt why)
  (raise (exn:fail:contract (format "format: ~a in ~s" why fmt) (current-continuation-marks))))

;; One %-directive: flags, width, precision, the conversion character.
(define directive-rx #px"^%(?:([0-9]+)\\$)?([-+ 0#]*)([0-9]*)(?:\\.([0-9]+))?(.)")

(define (emacs-format fmt . objects)
  (unless (string? fmt)
    (raise-argument-error 'format "string?" fmt))
  (define args (list->vector objects))
  (define out (open-output-string))
  (define n (string-length fmt))
  (let loop ([i 0] [next 0])
    (cond
      [(>= i n) (void)]
      [(char=? (string-ref fmt i) #\%)
       (define m (regexp-match directive-rx fmt i))
       (unless m (format-error fmt "Format string ends in middle of format specifier"))
       (define-values (field flags width precision conv)
         (values (cadr m) (caddr m) (cadddr m) (list-ref m 4) (string-ref (list-ref m 5) 0)))
       (define len (string-length (car m)))
       (cond
         [(char=? conv #\%)
          (write-string "%" out)
          (loop (+ i len) next)]
         [else
          (define index (if field (sub1 (string->number field)) next))
          (unless (< -1 index (vector-length args))
            (format-error fmt "Not enough arguments for format string"))
          ;; control-language R79: a width or precision past a million is an error, not a
          ;; padding of gigabytes.
          (define w (and (not (equal? width "")) (string->number width)))
          (define p (and precision (string->number precision)))
          (when (and w (> w format-width-limit))
            (format-error fmt "Format width too large"))
          (when (and p (> p format-width-limit))
            (format-error fmt "Format precision too large"))
          (write-string (directive conv flags w p (vector-ref args index) fmt)
                        out)
          (loop (+ i len) (add1 index))])]
      [else
       (write-char (string-ref fmt i) out)
       (loop (add1 i) next)]))
  (get-output-string out))

;; The largest width or precision a directive takes (control-language R79).
(define format-width-limit 1000000)

(define (directive conv flags width precision v fmt)
  (define left? (string-contains? flags "-"))
  (define zeros? (and (string-contains? flags "0") (not left?)))
  (define plus? (string-contains? flags "+"))
  (define space? (string-contains? flags " "))
  (define alt? (string-contains? flags "#"))
  (define (pad s [numeric? #f])
    (cond
      [(or (not width) (>= (string-length s) width)) s]
      [left? (string-append s (make-string (- width (string-length s)) #\space))]
      [(and zeros? numeric?)
       ;; Zeros go after the sign.
       (define sign? (and (positive? (string-length s)) (memv (string-ref s 0) '(#\- #\+ #\space))))
       (define body (if sign? (substring s 1) s))
       (string-append (if sign? (substring s 0 1) "")
                      (make-string (- width (string-length s)) #\0)
                      body)]
      [else (string-append (make-string (- width (string-length s)) #\space) s)]))
  (define (signed n s)
    (cond [(negative? n) s]
          [plus? (string-append "+" s)]
          [space? (string-append " " s)]
          [else s]))
  (define (number-arg)
    (cond [(real? v) v]
          [(char? v) (char->integer v)]
          [else (format-error fmt (format "Format specifier doesn't match argument type: %~a and ~a"
                                          conv (prin1-string v)))]))
  (define (integer-arg) (let ([x (number-arg)]) (if (exact-integer? x) x (exact-truncate x))))
  ;; A precision is the least number of digits, as C's: zeros in front, and then the 0 flag
  ;; pads with spaces.
  (define (at-least digits)
    (if (and precision (< (string-length digits) precision))
        (string-append (make-string (- precision (string-length digits)) #\0) digits)
        digits))
  (define numeric-pad? (not precision))
  (case conv
    [(#\s #\S)
     (define s ((if (char=? conv #\s) princ-string prin1-string) v))
     (pad (if (and precision (< precision (string-length s))) (substring s 0 precision) s))]
    [(#\d #\i)
     (define x (integer-arg))
     (pad (signed x (string-append (if (negative? x) "-" "") (at-least (number->string (abs x)))))
          numeric-pad?)]
    [(#\o #\x #\X)
     (define x (integer-arg))
     (define radix (if (char=? conv #\o) 8 16))
     (define digits (at-least (number->string (abs x) radix)))
     (define body (string-append (if (negative? x) "-" "")
                                 (if alt? (case conv [(#\o) "0"] [(#\x) "0x"] [else "0X"]) "")
                                 (if (char=? conv #\X) (string-upcase digits) digits)))
     (pad (signed x body) numeric-pad?)]
    [(#\c)
     (define c (cond [(char? v) v]
                     [(and (exact-nonnegative-integer? v)
                           (or (< v #xD800) (<= #xE000 v #x10FFFF)))
                      (integer->char v)]
                     [else (format-error fmt (format "Format specifier doesn't match argument type: %c and ~a"
                                                     (prin1-string v)))]))
     (pad (string c))]
    [(#\f #\e #\g)
     (define x (exact->inexact (number-arg)))
     (define p (or precision 6))
     (define body
       (case conv
         [(#\f) (fixed x p)]
         [(#\e) (exponential x p)]
         [else (general x (if (zero? p) 1 p) alt?)]))
     (pad (signed x body) #t)]
    [else (format-error fmt (format "Invalid format operation %~a" conv))]))

;; X with P digits after the point, as C's %f.
(define (fixed x p)
  (cond
    [(nan? x) "nan"]
    [(infinite? x) (if (> x 0) "inf" "-inf")]
    [else
     (define scaled (round (* (abs (inexact->exact x)) (expt 10 p))))
     (define digits (number->string scaled))
     (define padded (if (<= (string-length digits) p)
                        (string-append (make-string (- (add1 p) (string-length digits)) #\0) digits)
                        digits))
     (define int-part (substring padded 0 (- (string-length padded) p)))
     (define frac-part (substring padded (- (string-length padded) p)))
     (string-append (if (< x 0) "-" "") int-part (if (zero? p) "" (string-append "." frac-part)))]))

;; X as C's %e: one digit, the point, P digits, e, the exponent's sign and two digits or more.
(define (exponential x p)
  (cond
    [(or (nan? x) (infinite? x)) (fixed x p)]
    [(zero? x) (string-append (fixed 0.0 p) "e+00")]
    [else
     (define e0 (exact-floor (/ (log (abs x)) (log 10))))
     ;; The mantissa's rounding may carry it to 10.
     (define-values (mantissa e)
       (let* ([m (/ (abs (inexact->exact x)) (expt 10 e0))]
              [r (/ (round (* m (expt 10 p))) (expt 10 p))])
         (if (>= r 10) (values (/ r 10) (add1 e0)) (values r e0))))
     (string-append (if (< x 0) "-" "")
                    (fixed (exact->inexact mantissa) p)
                    "e" (if (negative? e) "-" "+")
                    (let ([d (number->string (abs e))]) (if (< (string-length d) 2) (string-append "0" d) d)))]))

;; X as C's %g: P significant digits, %e when the exponent is below -4 or at least P,
;; trailing zeros dropped unless ALT?.
(define (general x p alt?)
  (cond
    [(or (nan? x) (infinite? x)) (fixed x p)]
    [else
     (define e (if (zero? x) 0 (exact-floor (/ (log (abs x)) (log 10)))))
     (define s (if (or (< e -4) (>= e p))
                   (exponential x (sub1 p))
                   (fixed x (max 0 (- p 1 e)))))
     (if alt?
         s
         (let ([m (regexp-match #rx"^([^e]*)(e.*)?$" s)])
           (define mant (cadr m))
           (define trimmed (if (regexp-match? #rx"[.]" mant)
                               (regexp-replace #rx"[.]$" (regexp-replace #rx"0+$" mant "") "")
                               mant))
           (string-append trimmed (or (caddr m) ""))))]))
