#lang racket/base
;; Emacs regexp syntax translated to Racket pregexp syntax, plus the matcher entry point.
;;
;; Word characters are Unicode letters, combining marks and digits (a fixed stand-in for the
;; standard syntax table). Anchors are written as single-character lookarounds, so a match that starts at an
;; offset only needs the one character before the offset as context.

(require racket/string
         "core.rkt")

(provide (protect-out (struct-out syntax-table)
         standard-syntax-table
         syntax-table-getter
         current-table
         syntax-class-of
         syntax-word-char?
         emacs-regexp->pregexp
         compile-emacs-regexp
         regexp-search
         el-regexp-quote))

;; Syntax tables (manual, "Syntax Tables"), reduced to what regexps and word motion need: a
;; table maps characters to a syntax class character (#\w, #\_, #\space, #\. ...); entries
;; not set fall back to the parent table, then to the standard classes (word characters are
;; Unicode letters, marks and digits). Each buffer has its current table; editing.rkt sets
;; the getter that finds the current buffer's.
(struct syntax-table (entries [parent #:mutable]))
(define standard-syntax-table (syntax-table (make-hasheqv) #f))
(define syntax-table-getter (box (lambda () standard-syntax-table)))
(define (current-table) ((unbox syntax-table-getter)))

(define (base-word-char? c)
  (or (char-alphabetic? c) (char-numeric? c) (memq (char-general-category c) '(mn mc me)) #f))

(define (table-class t c)
  (cond [(not t) #f]
        [(hash-ref (syntax-table-entries t) c #f)]
        [else (table-class (syntax-table-parent t) c)]))

;; The current table's syntax class of character C, or #f for the standard class.
(define (syntax-class-of c) (table-class (current-table) c))

(define (syntax-word-char? c)
  (define k (syntax-class-of c))
  (if k (char=? k #\w) (base-word-char? c)))

;; Characters the current table makes word constituents, and word characters it makes
;; something else: (cons extra removed), both sorted strings; ("" . "") for the standard.
(define (word-overrides)
  (define seen (make-hasheqv))
  (let loop ([t (current-table)])
    (when t
      (for ([(c k) (in-hash (syntax-table-entries t))])
        (unless (hash-ref seen c #f) (hash-set! seen c k)))
      (loop (syntax-table-parent t))))
  (define (chars pred) (list->string (sort (for/list ([(c k) (in-hash seen)] #:when (pred c k)) c) char<?)))
  (cons (chars (lambda (c k) (and (char=? k #\w) (not (base-word-char? c)))))
        (chars (lambda (c k) (and (not (char=? k #\w)) (base-word-char? c))))))

(define current-word-overrides (make-parameter '("" . "")))

(define (bracket-of str)
  (string-append "[" (apply string-append (for/list ([c (in-string str)]) (quote-in-range c))) "]"))

(define (word-atom)
  (define o (current-word-overrides))
  (define base "\\p{L}|\\p{M}|\\p{N}")
  (define with-extra (if (string=? (car o) "") base (string-append base "|" (bracket-of (car o)))))
  (if (string=? (cdr o) "")
      (string-append "(?:" with-extra ")")
      (string-append "(?:(?!" (bracket-of (cdr o)) ")(?:" with-extra "))")))
(define (not-word-atom) (string-append "(?:(?!" (word-atom) ")(?s:.))"))
(define symbol-atom "(?:\\p{L}|\\p{M}|\\p{N}|[-_+*/&|<>=$%!?~^])")
(define space-set " \t\n\r\f")

(define (invalid-regexp msg) (signal 'invalid-regexp (list msg)))

(define (quote-literal c)
  (if (memv c '(#\( #\) #\| #\{ #\} #\\ #\. #\* #\+ #\? #\[ #\] #\^ #\$))
      (string #\\ c)
      (string c)))

;; Quote a character for use inside a pregexp bracket expression.
(define (quote-in-range c)
  (if (memv c '(#\\ #\] #\[ #\^ #\-))
      (string #\\ c)
      (string c)))

;; Named classes: (values literal-range-text property-atoms). With case folding, [:upper:] and
;; [:lower:] match any cased letter, as the manual specifies.
(define (named-class name fold?)
  (case (if (and fold? (member name '("upper" "lower"))) "cased" name)
    [("cased") (values "" '("\\p{Lu}" "\\p{Ll}" "\\p{Lt}"))]
    [("alpha") (values "" '("\\p{L}" "\\p{M}" "\\p{Nl}"))]
    [("alnum") (values "" '("\\p{L}" "\\p{M}" "\\p{Nl}" "\\p{Nd}"))]
    [("word") (values "" '("\\p{L}" "\\p{M}" "\\p{N}"))]
    [("digit") (values "0-9" '())]
    [("xdigit") (values "0-9a-fA-F" '())]
    [("upper") (values "" '("\\p{Lu}"))]
    [("lower") (values "" '("\\p{Ll}"))]
    [("space") (values " \t\n\r\f" '())]
    [("blank") (values " \t" '("\\p{Zs}"))]
    [("punct") (values "!-/:-@\\[-`{-~" '("\\p{P}" "\\p{S}"))]
    [("cntrl") (values "\u0000-\u001f\u007f" '())]
    [("graph") (values "!-~" '("(?:(?![\\p{Z}\\p{C}])[^\u0000-\u007f])"))]
    [("print") (values " -~" '("(?:(?!\\p{C})[^\u0000-\u007f])"))]
    [("ascii") (values "\u0000-\u007f" '())]
    [("nonascii" "multibyte") (values "\u0080-\U10FFFF" '())]
    [("unibyte") (values "\u0000-\u007f" '())]
    [else (invalid-regexp (format "Invalid character class name ~a" name))]))

;; Parse a bracket expression starting after the `[`. Returns (values pregexp-text next-index).
(define (translate-bracket s i fold?)
  (define n (string-length s))
  (define negated? (and (< i n) (char=? (string-ref s i) #\^)))
  (define start (if negated? (add1 i) i))
  (define range (open-output-string))
  (define props '())
  (define (range-char! c) (write-string (quote-in-range c) range))
  (define end
    (let loop ([j start])
      (when (>= j n) (invalid-regexp "Unmatched [ or [^"))
      (define c (string-ref s j))
      (cond
        [(and (char=? c #\]) (> j start)) (add1 j)]
        [(and (char=? c #\[) (< (add1 j) n) (char=? (string-ref s (add1 j)) #\:))
         (define close (let find ([k (+ j 2)])
                         (cond [(>= (add1 k) n) #f]
                               [(and (char=? (string-ref s k) #\:) (char=? (string-ref s (add1 k)) #\])) k]
                               [else (find (add1 k))])))
         (cond [close
                (define-values (lits ps) (named-class (substring s (+ j 2) close) fold?))
                (write-string lits range)
                (set! props (append props ps))
                (loop (+ close 2))]
               [else (range-char! c) (loop (add1 j))])]
        [(and (< (+ j 2) n) (char=? (string-ref s (add1 j)) #\-) (not (char=? (string-ref s (+ j 2)) #\])))
         (define hi (string-ref s (+ j 2)))
         (when (char<=? c hi)
           (range-char! c) (write-char #\- range) (range-char! hi))
         (loop (+ j 3))]
        [else (range-char! c) (loop (add1 j))])))
  (define lits (get-output-string range))
  (define text
    (cond
      [(null? props)
       (if (string=? lits "")
           (if negated? "(?s:.)" "(?!)")
           (string-append "[" (if negated? "^" "") lits "]"))]
      [else
       (define alts (string-join (append (if (string=? lits "") '() (list (string-append "[" lits "]")))
                                         props)
                                 "|"))
       (if negated?
           (string-append "(?:(?!" alts ")(?s:.))")
           (string-append "(?:" alts ")"))]))
  (values text end))

(define (syntax-class c negated?)
  (define atom
    (case c
      [(#\- #\space) (string-append "[" space-set "]")]
      [(#\w) (word-atom)]
      [(#\_) "[-_+*/&|<>=$%!?~^]"]
      [(#\.) "[.,;:?!#@~^'`]"]
      [(#\() "[(\\[{]"]
      [(#\)) "[)\\]}]"]
      [(#\") "\""]
      [(#\') "['`,@#]"]
      [(#\\) "\\\\"]
      [(#\<) ";"]
      [(#\>) "\n"]
      [else (invalid-regexp (format "Invalid syntax designator ~a" c))]))
  (if negated? (string-append "(?:(?!" atom ")(?s:.))") atom))

;; Translate an Emacs regexp to pregexp source text.
(define (emacs-regexp->pregexp s [fold? #f])
  (define n (string-length s))
  (define out (open-output-string))
  (define (emit . strs) (for-each (lambda (x) (write-string x out)) strs))
  ;; `start?` is true where `^` is an anchor and `*` is literal: at the start of the regexp or
  ;; just after \( or \|.
  (let loop ([i 0] [start? #t] [depth 0])
    (cond
      [(>= i n)
       (unless (zero? depth) (invalid-regexp "Unmatched ( or \\("))]
      [else
       (define c (string-ref s i))
       (define (at-end-context?)
         ;; `$` is an anchor at the end of the regexp or before \) or \|.
         (or (= (add1 i) n)
             (and (< (+ i 2) n)
                  (char=? (string-ref s (add1 i)) #\\)
                  (memv (string-ref s (+ i 2)) '(#\) #\|)))))
       (case c
         [(#\\)
          (when (= (add1 i) n) (invalid-regexp "Trailing backslash"))
          (define d (string-ref s (add1 i)))
          (case d
            [(#\()
             (cond
               [(and (< (+ i 2) n) (char=? (string-ref s (+ i 2)) #\?))
                (define m (regexp-match #rx"^\\?([0-9]*):" s (+ i 2)))
                (unless m (invalid-regexp "Invalid group syntax"))
                ;; \(?N: ... \) explicitly numbered groups are treated as ordinary groups.
                (emit (if (string=? (cadr m) "") "(?:" "("))
                (loop (+ i 2 (string-length (car m))) #t (add1 depth))]
               [else (emit "(") (loop (+ i 2) #t (add1 depth))])]
            [(#\))
             (when (zero? depth) (invalid-regexp "Unmatched ) or \\)"))
             (emit ")") (loop (+ i 2) #f (sub1 depth))]
            [(#\|) (emit "|") (loop (+ i 2) #t depth)]
            [(#\{)
             (define m (regexp-match #rx"^([0-9]*)(,?)([0-9]*)\\\\}" s (+ i 2)))
             (unless m (invalid-regexp "Invalid content of \\{\\}"))
             (define lo (if (string=? (cadr m) "") "0" (cadr m)))
             (emit "{" lo (caddr m) (cadddr m) "}")
             (loop (+ i 2 (string-length (car m))) #f depth)]
            [(#\w) (emit (word-atom)) (loop (+ i 2) #f depth)]
            [(#\W) (emit (not-word-atom)) (loop (+ i 2) #f depth)]
            [(#\s #\S)
             (when (= (+ i 2) n) (invalid-regexp "Invalid syntax designator"))
             (emit (syntax-class (string-ref s (+ i 2)) (char=? d #\S)))
             (loop (+ i 3) #f depth)]
            [(#\`) (emit "(?<!(?s:.))") (loop (+ i 2) #f depth)]
            [(#\') (emit "(?!(?s:.))") (loop (+ i 2) #f depth)]
            [(#\=) (invalid-regexp "\\= is not supported")]
            [(#\b)
             (emit "(?:(?<=" (word-atom) ")(?!" (word-atom) ")|(?<!" (word-atom) ")(?=" (word-atom) "))")
             (loop (+ i 2) #f depth)]
            [(#\B)
             (emit "(?:(?<=" (word-atom) ")(?=" (word-atom) ")|(?<!" (word-atom) ")(?!" (word-atom) "))")
             (loop (+ i 2) #f depth)]
            [(#\<) (emit "(?<!" (word-atom) ")(?=" (word-atom) ")") (loop (+ i 2) #f depth)]
            [(#\>) (emit "(?<=" (word-atom) ")(?!" (word-atom) ")") (loop (+ i 2) #f depth)]
            [(#\_)
             (when (= (+ i 2) n) (invalid-regexp "Invalid regexp"))
             (case (string-ref s (+ i 2))
               [(#\<) (emit "(?<!" symbol-atom ")(?=" symbol-atom ")")]
               [(#\>) (emit "(?<=" symbol-atom ")(?!" symbol-atom ")")]
               [else (invalid-regexp "Invalid regexp")])
             (loop (+ i 3) #f depth)]
            [(#\c #\C) (invalid-regexp "Category classes are not supported")]
            [else
             (cond [(char<=? #\1 d #\9) (emit "\\" (string d))]
                   [else (emit (quote-literal d))])
             (loop (+ i 2) #f depth)])]
         [(#\[)
          (define-values (text next) (translate-bracket s (add1 i) fold?))
          (emit text)
          (loop next #f depth)]
         [(#\^)
          (if start? (emit "(?<![^\n])") (emit "\\^"))
          (loop (add1 i) start? depth)]
         [(#\$)
          (if (at-end-context?) (emit "(?![^\n])") (emit "\\$"))
          (loop (add1 i) #f depth)]
         [(#\.) (emit "[^\n]") (loop (add1 i) #f depth)]
         [(#\* #\+ #\?)
          (cond [start? (emit (quote-literal c)) (loop (add1 i) #f depth)]
                [else
                 (emit (string c))
                 ;; A following ? makes the operator non-greedy.
                 (if (and (< (add1 i) n) (char=? (string-ref s (add1 i)) #\?))
                     (begin (emit "?") (loop (+ i 2) #f depth))
                     (loop (add1 i) #f depth))])]
         [else (emit (quote-literal c)) (loop (add1 i) #f depth)])]))
  (get-output-string out))

;; Compiled regexps by source string. Compiling is slow (milliseconds for patterns with Unicode
;; classes) and programs reuse a small set of patterns, so the cache is strong and is simply
;; emptied when it grows large.
(define cache (make-hash))
(define cache-fold (make-hash))
(define cache-limit 4000)
;; The source both caches keep, in characters, at most `cache-source-limit`: every principal
;; fills the same caches, so their count alone (4,000 keys of up to 65,536 bytes) would let
;; them hold gigabytes (spec/lisp/control-library.md#R126). Both are cleared when it is
;; passed.
(define cache-source 0)
(define cache-source-limit (* 16 1024 1024))

;; Compile an Emacs regexp; `fold?` requests case-insensitive matching.
(define (compile-emacs-regexp s fold?)
  (unless (string? s) (wrong-type 'stringp s))
  (define overrides (if (eq? (current-table) standard-syntax-table)
                        '("" . "")
                        (word-overrides)))
  (define standard? (equal? overrides '("" . "")))
  (define table (if fold? cache-fold cache))
  (define key (if standard? s (list s (car overrides) (cdr overrides))))
  (or (hash-ref table key #f)
      (let* ([src (parameterize ([current-word-overrides overrides])
                    (emacs-regexp->pregexp s fold?))]
             [rx (with-handlers ([exn:fail? (lambda (e) (invalid-regexp (exn-message e)))])
                   (pregexp (if fold? (string-append "(?i:" src ")") src)))])
        (when (>= (hash-count table) cache-limit) (hash-clear! table))
        (when (> (+ cache-source (string-length s)) cache-source-limit)
          (hash-clear! cache)
          (hash-clear! cache-fold)
          (set! cache-source 0))
        (set! cache-source (+ cache-source (string-length s)))
        (hash-set! table (if standard? (string->immutable-string s) key) rx)
        rx)))

;; Match `rx` against `str` starting at index `start`. Returns a list of (start . end) pairs or
;; #f. The character before `start` is supplied as lookbehind context.
(define (regexp-search rx str start [end #f])
  (define prefix (if (> start 0)
                     (string->bytes/utf-8 (string (string-ref str (sub1 start))))
                     #""))
  (regexp-match-positions rx str start end #f prefix))

(define (el-regexp-quote s)
  (unless (string? s) (wrong-type 'stringp s))
  (define out (open-output-string))
  (for ([c (in-string s)])
    (when (memv c '(#\[ #\* #\. #\\ #\? #\+ #\^ #\$))
      (write-char #\\ out))
    (write-char c out))
  (get-output-string out))
