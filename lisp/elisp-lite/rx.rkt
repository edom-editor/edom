#lang racket/base
;; The `rx` macro and `rx-to-string`: structured regexp notation to Emacs regexp strings.

(require racket/list
         racket/string
         "core.rkt"
         "regexp.rkt"
         "macros.rkt")

;; A translated piece: `parts` is a list of strings and Elisp forms (evaluated at run time and
;; concatenated); `level` is 0 for an alternation, 1 for a sequence, 2 for a single atom.
(struct piece (parts level))

(define (rx-error form) (signal 'error (list (format "rx: unsupported form ~s" form))))

(define (static s level) (piece (list s) level))

(define (bracket p)
  (piece (append (list "\\(?:") (piece-parts p) (list "\\)")) 2))
(define (as-atom p) (if (= (piece-level p) 2) p (bracket p)))
(define (as-seq-item p) (if (= (piece-level p) 0) (bracket p) p))

(define (sequence ps)
  (cond [(null? ps) (static "" 1)]
        [(null? (cdr ps)) (car ps)]
        [else (piece (append* (map (lambda (p) (piece-parts (as-seq-item p))) ps)) 1)]))

(define (alternation ps)
  (cond [(null? ps) (static "\\`a\\`" 2)]
        [(null? (cdr ps)) (car ps)]
        [else (piece (add-between-parts (map piece-parts ps) "\\|") 0)]))

(define (add-between-parts lists sep)
  (let loop ([ls lists])
    (if (null? (cdr ls)) (car ls) (append (car ls) (list sep) (loop (cdr ls))))))

(define (postfix op args)
  (define inner (as-atom (sequence (map translate args))))
  (piece (append (piece-parts inner) (list op)) 2))

(define class-names
  (hash 'digit "digit" 'numeric "digit" 'num "digit"
        'alpha "alpha" 'alphabetic "alpha" 'letter "alpha"
        'alnum "alnum" 'alphanumeric "alnum"
        'lower "lower" 'lower-case "lower" 'upper "upper" 'upper-case "upper"
        'space "space" 'whitespace "space" 'white "space" 'blank "blank"
        'punct "punct" 'punctuation "punct" 'word "word" 'wordchar "word"
        'xdigit "xdigit" 'hex-digit "xdigit" 'hex "xdigit"
        'cntrl "cntrl" 'control "cntrl" 'graph "graph" 'graphic "graph"
        'print "print" 'printing "print" 'ascii "ascii" 'nonascii "nonascii"
        'multibyte "multibyte" 'unibyte "unibyte"))

(define symbol-forms
  (hash 'bol "^" 'line-start "^" 'eol "$" 'line-end "$"
        'bos "\\`" 'string-start "\\`" 'bot "\\`" 'buffer-start "\\`"
        'eos "\\'" 'string-end "\\'" 'eot "\\'" 'buffer-end "\\'"
        'point "\\=" 'word-boundary "\\b" 'not-word-boundary "\\B"
        'bow "\\<" 'word-start "\\<" 'eow "\\>" 'word-end "\\>"
        'symbol-start "\\_<" 'symbol-end "\\_>"
        'nonl "." 'not-newline "." 'any "."
        'anychar "[^z-a]" 'anything "[^z-a]" 'unmatchable "\\`a\\`"
        'not-wordchar "\\W"))

(define syntax-codes
  (hash 'whitespace "-" 'punctuation "." 'word "w" 'symbol "_" 'open-parenthesis "("
        'close-parenthesis ")" 'expression-prefix "'" 'string-quote "\"" 'escape "\\"
        'comment-start "<" 'comment-end ">"))

;; The inside of a bracket expression for the arguments of `any`.
(define (char-set-body args)
  (define chars '())      ; literal characters
  (define ranges '())     ; "a-z" strings
  (define classes '())
  (for ([a (in-list args)])
    (cond
      [(exact-integer? a) (set! chars (cons (integer->char a) chars))]
      [(string? a)
       (let loop ([cs (string->list a)])
         (cond [(null? cs) (void)]
               [(and (pair? (cdr cs)) (char=? (cadr cs) #\-) (pair? (cddr cs)))
                (set! ranges (cons (string (car cs) #\- (caddr cs)) ranges))
                (loop (cdddr cs))]
               [else (set! chars (cons (car cs) chars)) (loop (cdr cs))]))]
      [(and (pair? a) (exact-integer? (car a)) (exact-integer? (cdr a)))
       (set! ranges (cons (string (integer->char (car a)) #\- (integer->char (cdr a))) ranges))]
      [(and (symbol? a) (hash-ref class-names a #f))
       => (lambda (n) (set! classes (cons (format "[:~a:]" n) classes)))]
      [else (rx-error a)]))
  ;; ] must come first, ^ must not, - goes last.
  (define cs (reverse chars))
  (define close? (memv #\] cs))
  (define dash? (memv #\- cs))
  (define caret? (memv #\^ cs))
  (define plain (filter (lambda (c) (not (memv c '(#\] #\- #\^)))) cs))
  (string-append (if close? "]" "")
                 (list->string plain)
                 (apply string-append (reverse ranges))
                 (apply string-append (reverse classes))
                 (if caret? "^" "")
                 (if dash? "-" "")))

(define (translate form)
  (cond
    [(string? form)
     (static (el-regexp-quote form) (if (= (string-length form) 1) 2 1))]
    [(exact-integer? form) (static (el-regexp-quote (string (integer->char form))) 2)]
    [(symbol? form)
     (cond [(hash-ref symbol-forms form #f) => (lambda (s) (static s 2))]
           [(hash-ref class-names form #f) => (lambda (n) (static (format "[[:~a:]]" n) 2))]
           [else (rx-error form)])]
    [(pair? form)
     (define args (list-copy* (cdr form)))
     (case (car form)
       [(seq : sequence and) (sequence (map translate args))]
       [(or \|) (alternation (map translate args))]
       [(zero-or-more * 0+) (postfix "*" args)]
       [(one-or-more + 1+) (postfix "+" args)]
       ;; (? X) reads as (32 X) and (?? X) as (63 X): `? ` and `??` are character syntax.
       [(zero-or-one optional opt ? 32) (postfix "?" args)]
       [(*? minimal-match) (postfix "*?" args)]
       [(+?) (postfix "+?" args)]
       [(?? 63) (postfix "??" args)]
       [(= repeat **)
        (cond
          [(and (eq? (car form) '=) (exact-integer? (car args)))
           (postfix (format "\\{~a\\}" (car args)) (cdr args))]
          [(and (pair? (cdr args)) (exact-integer? (car args)) (exact-integer? (cadr args)))
           (postfix (format "\\{~a,~a\\}" (car args) (cadr args)) (cddr args))]
          [(exact-integer? (car args)) (postfix (format "\\{~a\\}" (car args)) (cdr args))]
          [else (rx-error form)])]
       [(>=) (postfix (format "\\{~a,\\}" (car args)) (cdr args))]
       [(group submatch)
        (piece (append (list "\\(") (piece-parts (sequence (map translate args))) (list "\\)")) 2)]
       [(group-n submatch-n)
        (piece (append (list (format "\\(?~a:" (car args)))
                       (piece-parts (sequence (map translate (cdr args))))
                       (list "\\)"))
               2)]
       [(backref) (static (format "\\~a" (car args)) 2)]
       [(any in char) (static (string-append "[" (char-set-body args) "]") 2)]
       [(not-char) (static (string-append "[^" (char-set-body args) "]") 2)]
       [(not)
        (define arg (car args))
        (cond
          [(and (pair? arg) (memq (car arg) '(any in char)))
           (static (string-append "[^" (char-set-body (list-copy* (cdr arg))) "]") 2)]
          [(and (pair? arg) (eq? (car arg) 'syntax))
           (static (string-append "\\S" (hash-ref syntax-codes (cadr arg) (lambda () (rx-error form)))) 2)]
          [(and (symbol? arg) (hash-ref class-names arg #f))
           => (lambda (n) (static (format "[^[:~a:]]" n) 2))]
          [(eq? arg 'word-boundary) (static "\\B" 2)]
          [(exact-integer? arg) (static (string-append "[^" (char-set-body (list arg)) "]") 2)]
          [else (rx-error form)])]
       [(syntax)
        (static (string-append "\\s" (hash-ref syntax-codes (car args) (lambda () (rx-error form)))) 2)]
       [(literal) (piece (list `(regexp-quote ,(car args))) 1)]
       [(regexp regex)
        (if (string? (car args))
            (static (car args) 0)
            (piece (list (car args)) 0))]
       [(eval) (translate (funcall 'eval (car args)))]
       [else (rx-error form)])]
    [else (rx-error form)]))

(define (merge-strings parts)
  (let loop ([ps parts] [acc '()])
    (cond [(null? ps) (reverse acc)]
          [(and (string? (car ps)) (pair? acc) (string? (car acc)))
           (loop (cdr ps) (cons (string-append (car acc) (car ps)) (cdr acc)))]
          [else (loop (cdr ps) (cons (car ps) acc))])))

(define-macro (rx . forms)
  (define parts (merge-strings (piece-parts (sequence (map translate forms)))))
  (cond [(null? parts) ""]
        [(and (null? (cdr parts)) (string? (car parts))) (car parts)]
        [else `(concat ,@parts)]))

(defprim (rx-to-string form [no-group '()])
  (define p (translate form))
  (define parts (merge-strings (piece-parts (if (truthy? no-group) p (as-atom p)))))
  (apply string-append
         (map (lambda (x) (if (string? x) x (let ([v (funcall 'eval x)]) v))) parts)))
