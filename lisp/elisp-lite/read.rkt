#lang racket/base
;; The Elisp reader: text to data. Lists are Racket pairs, nil is '(), strings are fresh mutable
;; Racket strings, characters are integers, vectors are mutable Racket vectors.

(require "core.rkt")

(provide (protect-out el-read-all
         el-read-from-string
         file-shorthands
         current-shorthands
         bq-symbol unquote-symbol splice-symbol))


;; An integer written in RADIX: an optional sign, then digits and letters below it.
(define (parse-radix tok radix)
  (define m (regexp-match #rx"^([+-]?)([0-9a-zA-Z]+)$" tok))
  (and m
       (let loop ([cs (string->list (caddr m))] [v 0])
         (cond [(null? cs) (if (equal? (cadr m) "-") (- v) v)]
               [else
                (define c (char-downcase (car cs)))
                (define d (if (char-numeric? c) (- (char->integer c) 48) (+ 10 (- (char->integer c) 97))))
                (and (< d radix) (loop (cdr cs) (+ (* v radix) d)))]))))

(define bq-symbol (string->symbol "`"))
(define unquote-symbol (string->symbol ","))
(define splice-symbol (string->symbol ",@"))

(define eof-marker (string->uninterned-symbol "eof"))
(define close-paren (string->uninterned-symbol ")"))
(define close-bracket (string->uninterned-symbol "]"))
(define dot-marker (string->uninterned-symbol "."))

(define (read-error msg . args)
  (signal 'invalid-read-syntax (list (apply format msg args))))

(define (delimiter? c)
  (or (char-whitespace? c)
      (memv c '(#\( #\) #\[ #\] #\" #\' #\; #\` #\,))))

(define integer-rx #px"^[+-]?[0-9]+\\.?$")
(define float-rx #px"^[+-]?(?:[0-9]+\\.[0-9]+|\\.[0-9]+|[0-9]+)(?:[eE][+-]?[0-9]+)?$")
(define special-float-rx #px"^([+-]?)[0-9]+\\.[0-9]+e\\+(INF|NaN)$")

;; Symbol shorthands (manual, "Shorthands"): (SHORTHAND . LONGHAND) pairs; a symbol whose
;; name starts with SHORTHAND (the longest that matches) is read with LONGHAND instead.
(define current-shorthands (make-parameter '()))

(define (apply-shorthands tok)
  (define best
    (for/fold ([best #f]) ([sh (in-list (current-shorthands))])
      (if (and (string-prefix-of? (car sh) tok)
               (or (not best) (> (string-length (car sh)) (string-length (car best)))))
          sh
          best)))
  (if best (string-append (cdr best) (substring tok (string-length (car best)))) tok))

(define (string-prefix-of? p s)
  (and (<= (string-length p) (string-length s)) (string=? p (substring s 0 (string-length p)))))

;; The `read-symbol-shorthands' a file sets in its local variables section (the last
;; "Local Variables:" ... "End:" block in its final 3000 characters).
(define (file-shorthands text)
  (define n (string-length text))
  (define tail (substring text (max 0 (- n 3000))))
  (define m (regexp-match-positions* #rx"(?m:^([^\n]*)Local Variables:[ \t]*\n)" tail))
  (cond
    [(null? m) '()]
    [else
     (define start (cdr (last-of m)))
     (define prefix (let ([line (substring tail (car (last-of m)) start)])
                      (car (regexp-match #rx"^[^L]*" line))))
     (define lines
       (let loop ([ls (regexp-split #rx"\n" (substring tail start))] [acc '()])
         (cond [(null? ls) (reverse acc)]
               [else
                (define l (car ls))
                (define body (if (string-prefix-of? prefix l) (substring l (string-length prefix)) l))
                (if (regexp-match? #rx"^[ \t]*End:" body) (reverse acc) (loop (cdr ls) (cons body acc)))])))
     (define block (apply string-append (map (lambda (l) (string-append l "\n")) lines)))
     (define vm (regexp-match-positions #rx"(?m:^[ \t]*read-symbol-shorthands:)" block))
     (cond
       [(not vm) '()]
       [else
        (with-handlers ([(lambda (e) #t) (lambda (e) '())])
          (define-values (v _end) (el-read-from-string block (cdr (car vm))))
          (for/list ([p (in-list v)] #:when (and (pair? p) (string? (car p)) (string? (cdr p))))
            (cons (car p) (cdr p))))])]))

(define (last-of l) (if (null? (cdr l)) (car l) (last-of (cdr l))))

(define (token->value tok)
  (cond
    [(regexp-match? integer-rx tok)
     (string->number (let ([n (string-length tok)])
                       (if (char=? (string-ref tok (sub1 n)) #\.) (substring tok 0 (sub1 n)) tok))
                     10)]
    [(regexp-match? float-rx tok)
     (let ([v (string->number (if (memv (string-ref tok 0) '(#\. #\+))
                                  (if (char=? (string-ref tok 0) #\+)
                                      (let ([r (substring tok 1)])
                                        (if (char=? (string-ref r 0) #\.) (string-append "0" r) r))
                                      (string-append "0" tok))
                                  (regexp-replace #rx"^-\\." tok "-0."))
                              10)])
       (if v (exact->inexact v) (el-intern tok)))]
    [(regexp-match special-float-rx tok)
     => (lambda (m)
          (define neg? (equal? (cadr m) "-"))
          (if (equal? (caddr m) "INF")
              (if neg? -inf.0 +inf.0)
              (if neg? (- +nan.0) +nan.0)))]
    [else (el-intern tok)]))

;; A reader over string `s`. `line-of` maps a string index to a line number.
(define (make-reader s line-offset)
  (define n (string-length s))
  (define pos 0)
  (define line line-offset)
  (define (peek) (if (< pos n) (string-ref s pos) eof))
  (define (peek2) (if (< (add1 pos) n) (string-ref s (add1 pos)) eof))
  (define (next!)
    (define c (string-ref s pos))
    (set! pos (add1 pos))
    (when (char=? c #\newline) (set! line (add1 line)))
    c)
  (define (need!)
    (when (>= pos n) (signal 'end-of-file '()))
    (next!))

  (define (skip-ws!)
    (let loop ()
      (define c (peek))
      (cond [(eof-object? c) (void)]
            [(char-whitespace? c) (next!) (loop)]
            [(char=? c #\;)
             (let eat ()
               (define c (peek))
               (unless (or (eof-object? c) (char=? c #\newline)) (next!) (eat)))
             (loop)]
            [else (void)])))

  ;; #N= labels, and replacing a label's placeholder by its object once it is read.
  (define labels (make-hasheqv))
  (define (substitute! x placeholder v)
    (define seen (make-hasheq))
    (let walk ([x x])
      (unless (hash-ref seen x #f)
        (cond
          [(pair? x)
           (hash-set! seen x #t)
           (if (eq? (car x) placeholder) (setcar! x v) (walk (car x)))
           (if (eq? (cdr x) placeholder) (setcdr! x v) (walk (cdr x)))]
          [(vector? x)
           (hash-set! seen x #t)
           (for ([e (in-vector x)] [i (in-naturals)])
             (if (eq? e placeholder) (vector-set! x i v) (walk e)))]
          [else (void)]))))

  (define (hex-digits! max)
    (let loop ([v 0] [k 0])
      (define c (peek))
      (define d (and (char? c) (< k max) (string->number (string c) 16)))
      (if d (begin (next!) (loop (+ (* v 16) d) (add1 k))) v)))

  ;; Parse the part of a character escape after the backslash; returns an integer.
  (define (read-escape! in-string?)
    (define c (need!))
    (case c
      [(#\a) 7] [(#\b) 8] [(#\t) 9] [(#\n) 10] [(#\v) 11] [(#\f) 12] [(#\r) 13]
      [(#\e) 27] [(#\d) 127]
      [(#\s) (if (and (eqv? (peek) #\-) (not in-string?))
                 (begin (next!) (bitwise-ior (read-char-code! in-string?) (arithmetic-shift 1 23)))
                 32)]
      [(#\x) (hex-digits! 100)]
      [(#\u) (hex-digits! 4)]
      [(#\U) (hex-digits! 8)]
      [(#\N)
       (unless (eqv? (peek) #\{) (read-error "Invalid \\N escape"))
       (next!)
       (let ([name (let loop ([acc '()])
                     (define c (need!))
                     (if (char=? c #\}) (list->string (reverse acc)) (loop (cons c acc))))])
         (cond [(regexp-match #rx"^U\\+([0-9a-fA-F]+)$" name)
                => (lambda (m) (string->number (cadr m) 16))]
               [else (read-error "Unknown character name ~a" name)]))]
      [(#\^) (control (read-char-code! in-string?))]
      [(#\C) (if (eqv? (peek) #\-)
                 (begin (next!) (control (read-char-code! in-string?)))
                 67)]
      [(#\M) (modifier! 27 77 in-string?)]
      [(#\S) (modifier! 25 83 in-string?)]
      [(#\H) (modifier! 24 72 in-string?)]
      [(#\A) (modifier! 22 65 in-string?)]
      [else
       (cond [(char<=? #\0 c #\7)
              (let loop ([v (- (char->integer c) 48)] [k 1])
                (define d (peek))
                (if (and (char? d) (char<=? #\0 d #\7) (< k 3))
                    (begin (next!) (loop (+ (* v 8) (- (char->integer d) 48)) (add1 k)))
                    v))]
             [else (char->integer c)])]))

  (define (modifier! bit literal in-string?)
    (if (eqv? (peek) #\-)
        (begin (next!) (bitwise-ior (read-char-code! in-string?) (arithmetic-shift 1 bit)))
        literal))

  (define (control code)
    (cond [(= code 63) 127]
          [(or (<= 64 code 95) (<= 97 code 122)) (bitwise-and code 31)]
          [else (bitwise-ior code (arithmetic-shift 1 26))]))

  ;; A character, possibly escaped, as an integer.
  (define (read-char-code! in-string?)
    (define c (need!))
    (if (char=? c #\\) (read-escape! in-string?) (char->integer c)))

  (define (read-string!)
    (define out (open-output-string))
    (let loop ()
      (define c (need!))
      (cond
        [(char=? c #\") (void)]
        [(char=? c #\\)
         (define d (peek))
         (cond [(eof-object? d) (signal 'end-of-file '())]
               [(or (char=? d #\newline) (char=? d #\space)) (next!)]
               [else
                (define code
                  (let ([c (read-escape! #t)])
                    ;; "\M-a" in a string is the meta character of the manual's "Non-ASCII
                    ;; Characters in Strings": its code plus 128.
                    (if (and (bitwise-bit-set? c 27) (< (bitwise-and c #x3fffff) 128))
                        (+ 128 (bitwise-and c #x7f))
                        c)))
                (unless (or (<= 0 code #xD7FF) (<= #xE000 code #x10FFFF))
                  (read-error "Character ~a cannot be stored in a string" code))
                (write-char (integer->char code) out)])
         (loop)]
        [else (write-char c out) (loop)]))
    (get-output-string out))

  (define (read-token!)
    (define out (open-output-string))
    (define escaped? #f)
    (let loop ()
      (define c (peek))
      (cond [(eof-object? c) (void)]
            [(char=? c #\\)
             (next!)
             (set! escaped? #t)
             (write-char (need!) out)
             (loop)]
            [(delimiter? c) (void)]
            [else (write-char (next!) out) (loop)]))
    (values (get-output-string out) escaped?))

  (define (read-list! close start-line)
    (define (finish head) head)
    (let loop ([acc '()])
      (define v (read-form! #t))
      (cond
        [(eq? v close) (finish (reverse acc))]
        [(eq? v eof-marker) (signal 'end-of-file '())]
        [(eq? v dot-marker)
         (when (null? acc) (read-error "Dot at start of list"))
         (define tail (read-form! #f))
         (define end (read-form! #t))
         (unless (eq? end close) (read-error "Expected one form after dot"))
         (let build ([acc acc] [tail tail])
           (if (null? acc) tail (build (cdr acc) (cons (car acc) tail))))]
        [(or (eq? v close-paren) (eq? v close-bracket)) (read-error "Mismatched delimiter")]
        [else (loop (cons v acc))])))

  (define (read-hash-literal! spec)
    (unless (pair? spec) (read-error "Unsupported #s literal"))
    (if (eq? (car spec) 'hash-table) (read-hash-table spec) (el-record (list->vector spec))))

  (define (read-hash-table spec)
    (define plist (cdr spec))
    (define test (plist-lookup plist 'test 'eql))
    (define h (case test
                [(eq) (make-hasheq)]
                [(equal) (make-hash)]
                [else (make-hasheqv)]))
    (let loop ([d (plist-lookup plist 'data '())])
      (when (and (pair? d) (pair? (cdr d)))
        (hash-set! h (car d) (cadr d))
        (loop (cddr d))))
    h)

  ;; Read one form. With `markers?`, closing delimiters and a lone dot are returned as markers.
  (define (read-form! markers?)
    (skip-ws!)
    (define c (peek))
    (cond
      [(eof-object? c) (if markers? eof-marker (signal 'end-of-file '()))]
      [(char=? c #\()
       (define start-line line)
       (next!)
       (define v (read-list! close-paren start-line))
       (when (pair? v) (hash-set! form-lines v start-line))
       v]
      [(char=? c #\))
       (next!)
       (if markers? close-paren (read-error "Unexpected )"))]
      [(char=? c #\[)
       (next!)
       (define items (read-list! close-bracket line))
       (unless (proper-list? items) (read-error "Dotted vector"))
       (list->vector items)]
      [(char=? c #\])
       (next!)
       (if markers? close-bracket (read-error "Unexpected ]"))]
      [(char=? c #\") (next!) (read-string!)]
      [(char=? c #\') (next!) (list 'quote (read-form! #f))]
      [(char=? c #\`) (next!) (list bq-symbol (read-form! #f))]
      [(char=? c #\,)
       (next!)
       (if (eqv? (peek) #\@)
           (begin (next!) (list splice-symbol (read-form! #f)))
           (list unquote-symbol (read-form! #f)))]
      [(char=? c #\?)
       (define d (peek2))
       (cond [(eof-object? d) (read-error "Invalid character syntax")]
             [else (next!) (read-char-code! #f)])]
      [(char=? c #\#)
       (define d (peek2))
       (case d
         [(#\') (next!) (next!) (list 'function (read-form! #f))]
         [(#\:)
          (next!) (next!)
          (let-values ([(tok _) (read-token!)]) (string->uninterned-symbol tok))]
         [(#\x #\X #\o #\O #\b #\B)
          (next!) (next!)
          (let-values ([(tok _) (read-token!)])
            (or (string->number tok (case d [(#\x #\X) 16] [(#\o #\O) 8] [else 2]))
                (read-error "Invalid number #~a~a" d tok)))]
         [(#\s)
          (next!) (next!)
          (read-hash-literal! (read-form! #f))]
         [(#\()
          (next!)
          ;; #("text" START END PROPS ...): the properties are dropped by the reader.
          (let ([v (read-form! #f)])
            (if (and (pair? v) (string? (car v))) (car v) (read-error "Invalid #( syntax")))]
         [(#\#) (next!) (next!) (string->symbol "")]
         [(#\0 #\1 #\2 #\3 #\4 #\5 #\6 #\7 #\8 #\9)
          ;; #N=FORM labels FORM and #N# refers to it (manual, "Circular Objects").
          (next!)
          (let ([n (let loop ([v 0])
                     (define c (peek))
                     (if (and (char? c) (char<=? #\0 c #\9))
                         (begin (next!) (loop (+ (* v 10) (- (char->integer c) 48))))
                         v))])
            (case (need!)
              [(#\=)
               (define placeholder (string->uninterned-symbol "placeholder"))
               (hash-set! labels n placeholder)
               (define v (read-form! #f))
               (hash-set! labels n v)
               (substitute! v placeholder v)
               v]
              [(#\#) (hash-ref labels n (lambda () (read-error "Undefined label #~a#" n)))]
              ;; #RADIXrDIGITS: an integer in that radix, 2 to 36 (manual, "Integer Basics").
              [(#\r #\R)
               (let-values ([(tok _) (read-token!)])
                 (or (and (<= 2 n 36) (parse-radix tok n))
                     (read-error "Invalid read syntax: #~ar~a" n tok)))]
              [else (read-error "Invalid read syntax: #~a" n)]))]
         [(#\$) (next!) (next!) '()]
         [else (read-error "Invalid read syntax: #~a" d)])]
      [else
       (define-values (tok escaped?) (read-token!))
       (cond [escaped? (el-intern tok)]
             [(string=? tok ".")
              (if markers? dot-marker (read-error "Unexpected dot"))]
             [(pair? (current-shorthands))
              (define v (token->value tok))
              (if (symbol? v) (el-intern (apply-shorthands tok)) v)]
             [else (token->value tok)])]))

  (values (lambda () (read-form! #f))
          (lambda () (skip-ws!) (>= pos n))
          (lambda () pos)
          (lambda (p) (set! pos p))))

;; Read every form in `str`. Lines are numbered from `line`.
(define (el-read-all str #:line [line 1])
  (define-values (read-one at-end? get-pos set-pos!) (make-reader str line))
  (let loop ([acc '()])
    (if (at-end?) (reverse acc) (loop (cons (read-one) acc)))))

;; Read one form starting at index `start`. Returns the form and the index after it.
(define (el-read-from-string str [start 0])
  (define-values (read-one at-end? get-pos set-pos!) (make-reader str 1))
  (set-pos! start)
  (define v (read-one))
  (values v (get-pos)))
