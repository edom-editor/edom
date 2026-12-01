#lang racket/base
;; Primitives: strings, characters, text properties on strings, regexp matching and match data.
;;
;; Elisp strings are Racket strings. Text properties live in a weak side table keyed by the
;; string object: a sorted list of (start end . plist) runs.

(require racket/list
         racket/string
         (prefix-in api: (only-in "../runtime/api.rkt" current-tree-backend buffer-text-property))
         "core.rkt"
         "print.rkt"
         "regexp.rkt"
         "lists.rkt")

(provide (protect-out string-props set-string-props! props-slice shift-props
         el-substring el-concat fold-search?
         get-match-data set-match-data! match-in-string! match-string-source
         expand-replacement el-string-match word-char?
         plist-equal? normalize-props))

;; ---------------------------------------------------------------------------------------------
;; Text properties

(define props-table (make-weak-hasheq))
(define (string-props s) (hash-ref props-table s '()))
(define (set-string-props! s runs)
  (if (null? runs) (hash-remove! props-table s) (hash-set! props-table s runs))
  s)

;; Runs clipped to [start, end) and shifted so `start` becomes `offset`.
(define (props-slice runs start end [offset 0])
  (for/list ([r (in-list runs)]
             #:when (and (< (car r) end) (> (cadr r) start)))
    (list* (+ offset (- (max (car r) start) start))
           (+ offset (- (min (cadr r) end) start))
           (cddr r))))
(define (shift-props runs delta)
  (map (lambda (r) (list* (+ (car r) delta) (+ (cadr r) delta) (cddr r))) runs))

(define (plist-equal? a b)
  (define (keys p) (let loop ([p p]) (if (and (pair? p) (pair? (cdr p))) (cons (car p) (loop (cddr p))) '())))
  (and (= (length (keys a)) (length (keys b)))
       (for/and ([k (in-list (keys a))])
         (define other (let loop ([p b]) (cond [(and (pair? p) (pair? (cdr p)))
                                                (if (eq? (car p) k) p (loop (cddr p)))]
                                               [else #f])))
         (and other (equal? (plist-lookup a k) (cadr other))))))

;; Merge adjacent runs with equal properties and drop empty ones.
(define (normalize-props runs)
  (let loop ([rs (sort (filter (lambda (r) (and (< (car r) (cadr r)) (pair? (cddr r)))) runs)
                       < #:key car)])
    (cond [(or (null? rs) (null? (cdr rs))) rs]
          [(and (= (cadr (car rs)) (car (cadr rs))) (plist-equal? (cddr (car rs)) (cddr (cadr rs))))
           (loop (cons (list* (car (car rs)) (cadr (cadr rs)) (cddr (car rs))) (cddr rs)))]
          [else (cons (car rs) (loop (cdr rs)))])))

(define (props-at s pos)
  (or (for/first ([r (in-list (string-props s))] #:when (and (<= (car r) pos) (< pos (cadr r))))
        (cddr r))
      '()))

;; Apply `update` (plist -> plist) to the properties of [start, end).
(define (update-props! s start end update)
  (define runs (string-props s))
  ;; Cut points: every boundary inside the range.
  (define cuts
    (sort (remove-duplicates
           (append (list start end)
                   (for*/list ([r (in-list runs)] [p (in-list (list (car r) (cadr r)))]
                               #:when (< start p end))
                     p)))
          <))
  (define inside
    (for/list ([a (in-list cuts)] [b (in-list (cdr cuts))])
      (list* a b (update (props-at s a)))))
  (define outside
    (append (props-slice runs 0 start 0)
            (shift-props (props-slice runs end (string-length s) 0) end)))
  (set-string-props! s (normalize-props (append outside inside))))

(define (plist-set plist k v)
  (let loop ([p plist])
    (cond [(and (pair? p) (pair? (cdr p)))
           (if (eq? (car p) k) (list* k v (cddr p)) (list* (car p) (cadr p) (loop (cddr p))))]
          [else (list k v)])))
(define (plist-merge base new)
  (let loop ([n new] [acc base])
    (if (and (pair? n) (pair? (cdr n))) (loop (cddr n) (plist-set acc (car n) (cadr n))) acc)))

(define (copy-string-with-props s)
  (define c (string-copy s))
  (define runs (string-props s))
  (unless (null? runs) (set-string-props! c runs))
  c)
(set-box! string-copier copy-string-with-props)

(defprim (propertize s . props)
  (unless (string? s) (wrong-type 'stringp s))
  (define c (copy-string-with-props s))
  (unless (or (null? props) (zero? (string-length c)))
    (update-props! c 0 (string-length c) (lambda (old) (plist-merge old props))))
  c)
;; Without an object this asks the core about the current buffer (protocol `text-property`),
;; when the command runs against one; a string buffer in a test has no properties.
(defprim (get-text-property pos prop [s '()])
  (cond
    [(string? s) (plist-lookup (props-at s pos) prop)]
    [(and (null? s) (symbol? prop) (exact-positive-integer? pos) (api:current-tree-backend))
     (or (api:buffer-text-property (sub1 pos) (symbol->string prop)) '())]
    [else '()]))
(defprim (get-char-property pos prop [s '()])
  (if (string? s) (plist-lookup (props-at s pos) prop) '()))
(defprim (get-pos-property pos prop [s '()])
  (if (string? s) (plist-lookup (props-at s pos) prop) '()))
(defprim (text-properties-at pos [s '()])
  (if (string? s) (props-at s pos) '()))
(defprim (put-text-property start end prop val [s '()])
  (when (string? s) (update-props! s start end (lambda (old) (plist-set old prop val))))
  '())
(defprim (add-text-properties start end props [s '()])
  (when (string? s) (update-props! s start end (lambda (old) (plist-merge old props))))
  't)
(defprim (set-text-properties start end props [s '()])
  (when (string? s) (update-props! s start end (lambda (old) (list-copy* props))))
  't)
(defprim (remove-text-properties start end props [s '()])
  (when (string? s)
    (define keys (let loop ([p props]) (if (pair? p) (cons (car p) (loop (if (pair? (cdr p)) (cddr p) '()))) '())))
    (update-props! s start end
                   (lambda (old)
                     (let loop ([p old])
                       (cond [(and (pair? p) (pair? (cdr p)))
                              (if (memq (car p) keys) (loop (cddr p)) (list* (car p) (cadr p) (loop (cddr p))))]
                             [else '()])))))
  't)
(defprim (remove-list-of-text-properties start end keys [s '()])
  (when (string? s)
    (update-props! s start end
                   (lambda (old)
                     (let loop ([p old])
                       (cond [(and (pair? p) (pair? (cdr p)))
                              (if (memq (car p) keys) (loop (cddr p)) (list* (car p) (cadr p) (loop (cddr p))))]
                             [else '()])))))
  't)
(defprim (next-single-property-change pos prop [s '()] [limit '()])
  (cond
    [(string? s)
     (define here (plist-lookup (props-at s pos) prop))
     (or (for/first ([i (in-range (add1 pos) (string-length s))]
                     #:unless (eq? here (plist-lookup (props-at s i) prop)))
           i)
         limit)]
    [else limit]))
(defprim (text-property-any start end prop val [s '()])
  (cond [(string? s)
         (or (for/first ([i (in-range start end)] #:when (eq? val (plist-lookup (props-at s i) prop))) i)
             '())]
        [else '()]))
(defprim (substring-no-properties s [from '()] [to '()])
  (string-copy (el-substring s from to)))

(define (props-equal? a b)
  (define (expand s)
    (for/list ([i (in-range (string-length s))]) (props-at s i)))
  (and (= (string-length a) (string-length b))
       (andmap plist-equal? (expand a) (expand b))))
(define (equal-including-properties? a b)
  (cond [(and (string? a) (string? b)) (and (string=? a b) (props-equal? a b))]
        [(and (pair? a) (pair? b))
         (and (equal-including-properties? (car a) (car b))
              (equal-including-properties? (cdr a) (cdr b)))]
        [(and (vector? a) (vector? b))
         (and (= (vector-length a) (vector-length b))
              (for/and ([x (in-vector a)] [y (in-vector b)]) (equal-including-properties? x y)))]
        [else (equal? a b)]))
(defprim (equal-including-properties a b) (bool (equal-including-properties? a b)))

;; ---------------------------------------------------------------------------------------------
;; Characters

(define (word-char? c) (syntax-word-char? c))

(define (code->char v)
  (if (and (exact-integer? v) (or (<= 0 v #xD7FF) (<= #xE000 v #x10FFFF)))
      (integer->char v)
      (wrong-type 'characterp v)))

(define (str x) (if (string? x) x (wrong-type 'stringp x)))
;; Functions that take "a string or a symbol".
(define (strsym x)
  (cond [(string? x) x] [(el-symbol? x) (el-symbol-name x)] [else (wrong-type 'stringp x)]))

(define (upcase-char c)
  (define u (char-upcase c))
  ;; Racket maps a few characters to themselves where a simple mapping exists in Emacs.
  u)

(define (case-op char-op string-op)
  (lambda (x)
    (cond [(string? x) (string-op x)]
          [(exact-integer? x)
           (if (or (<= 0 x #xD7FF) (<= #xE000 x #x10FFFF))
               (char->integer (char-op (integer->char x)))
               x)]
          [else (wrong-type 'char-or-string-p x)])))

(define (string-map* f s)
  (define out (make-string (string-length s)))
  (for ([c (in-string s)] [i (in-naturals)]) (string-set! out i (f c)))
  out)

(define (capitalize-string s all?)
  ;; The first character of each word is upcased; with `all?` the rest are downcased.
  (define out (make-string (string-length s)))
  (for/fold ([in-word? #f]) ([c (in-string s)] [i (in-naturals)])
    (string-set! out i (cond [(not (word-char? c)) c]
                             [in-word? (if all? (char-downcase c) c)]
                             [else (char-upcase c)]))
    (word-char? c))
  out)

(defprims
  [upcase (case-op upcase-char (lambda (s) (string-map* upcase-char s)))]
  [downcase (case-op char-downcase (lambda (s) (string-map* char-downcase s)))]
  [capitalize (case-op upcase-char (lambda (s) (capitalize-string s #t)))]
  [upcase-initials (case-op upcase-char (lambda (s) (capitalize-string s #f)))])

(defprim (char-to-string c) (string (code->char c)))
(defprim (string-to-char s) (if (zero? (string-length (str s))) 0 (char->integer (string-ref s 0))))
(defprim (char-equal a b)
  (bool (if (fold-search?)
            (char=? (char-foldcase (code->char a)) (char-foldcase (code->char b)))
            (eqv? a b))))
(defprim (char-uppercase-p c) (bool (char-upper-case? (code->char c))))
;; Columns a character takes (manual, "Size of Displayed Text"): 2 for East Asian wide and
;; fullwidth characters, 0 for combining marks, `tab-width' for a tab.
(define (wide-char? c)
  (or (<= #x1100 c #x115F) (<= #x2E80 c #x303E) (<= #x3041 c #x33FF) (<= #x3400 c #x4DBF)
      (<= #x4E00 c #x9FFF) (<= #xA000 c #xA4CF) (<= #xAC00 c #xD7A3) (<= #xF900 c #xFAFF)
      (<= #xFE30 c #xFE4F) (<= #xFF00 c #xFF60) (<= #xFFE0 c #xFFE6) (<= #x1F300 c #x1F64F)
      (<= #x1F900 c #x1F9FF) (<= #x20000 c #x3FFFD)))
(define (el-char-width c)
  (cond [(= c 9) (let ([tw (el-symbol-value 'tab-width)]) (if (exact-integer? tw) tw 8))]
        [(or (< c 32) (= c 127)) 2]
        [(wide-char? c) 2]
        [(and (< c #x110000) (memq (char-general-category (integer->char c)) '(mn me))) 0]
        [else 1]))
(defprim (char-width c) (el-char-width c))
(defprim (max-char . _) #x3FFFFF)
(defprim (multibyte-string-p s)
  (bool (and (string? s) (for/or ([c (in-string s)]) (char>? c #\u007f)))))
(defprim (string-to-multibyte s) s)
(defprim (string-to-unibyte s) s)
(defprim (string-as-unibyte s) s)
(defprim (string-as-multibyte s) s)
(defprim (string-make-multibyte s) s)
(defprim (string-make-unibyte s) s)
(defprim (decode-coding-string s . _) s)
(defprim (encode-coding-string s . _) s)
(defprim (string-bytes s) (bytes-length (string->bytes/utf-8 (str s))))
(defprim (string-width s [from '()] [to '()])
  (define str* (str s))
  (define a (if (null? from) 0 from))
  (define b (if (null? to) (string-length str*) to))
  (for/sum ([c (in-string str* a b)]) (el-char-width (char->integer c))))
(defprim (char-syntax c)
  (define ch (code->char c))
  (char->integer (cond [(syntax-class-of ch)]
                       [(word-char? ch) #\w]
                       [(memv ch '(#\space #\tab #\newline #\return #\page)) #\space]
                       [(memv ch '(#\_ #\- #\+ #\* #\/ #\& #\| #\< #\> #\=)) #\_]
                       [(memv ch '(#\( #\[ #\{)) #\(]
                       [(memv ch '(#\) #\] #\})) #\)]
                       [(char=? ch #\") #\"]
                       [else #\.])))

;; ucs-normalize: Unicode normalization and the list of combining characters (approximated as
;; the characters in general categories Mn and Me).
(hash-set! lazy-features 'ucs-normalize
           (lambda ()
             (defvar! 'ucs-normalize-combining-chars
               (for/list ([i (in-range #x300 #x1F000)]
                          #:unless (<= #xD800 i #xDFFF)
                          #:when (memq (char-general-category (integer->char i)) '(mn me)))
                 i))
             (fset! 'ucs-normalize-NFC-string (lambda (s) (string-normalize-nfc (str s))))
             (fset! 'ucs-normalize-NFD-string (lambda (s) (string-normalize-nfd (str s))))
             (fset! 'ucs-normalize-NFKC-string (lambda (s) (string-normalize-nfkc (str s))))
             (fset! 'ucs-normalize-NFKD-string (lambda (s) (string-normalize-nfkd (str s))))))

;; ---------------------------------------------------------------------------------------------
;; Building and slicing strings

(define (el-concat args)
  (define out (open-output-string))
  (define runs '())
  (define pos 0)
  (for ([a (in-list args)])
    (cond
      [(string? a)
       (define ps (string-props a))
       (unless (null? ps) (set! runs (append runs (shift-props ps pos))))
       (write-string a out)
       (set! pos (+ pos (string-length a)))]
      [(or (pair? a) (null? a) (vector? a))
       (for ([c (in-list (seq->list a))])
         (write-char (code->char c) out)
         (set! pos (add1 pos)))]
      [else (wrong-type 'sequencep a)]))
  (define s (get-output-string out))
  (unless (null? runs) (set-string-props! s (normalize-props runs)))
  s)
(defprim (concat . args) (el-concat args))

(define (el-substring s [from '()] [to '()])
  (define (clamp-index v default n)
    (cond [(null? v) default]
          [(not (exact-integer? v)) (wrong-type 'integerp v)]
          [(< v 0) (+ n v)]
          [else v]))
  (cond
    [(string? s)
     (define n (string-length s))
     (define a (clamp-index from 0 n))
     (define b (clamp-index to n n))
     (unless (<= 0 a b n) (args-out-of-range s from to))
     (define r (substring s a b))
     (define ps (string-props s))
     (unless (null? ps) (set-string-props! r (props-slice ps a b)))
     r]
    [(vector? s)
     (define n (vector-length s))
     (define a (clamp-index from 0 n))
     (define b (clamp-index to n n))
     (unless (<= 0 a b n) (args-out-of-range s from to))
     (for/vector ([i (in-range a b)]) (vector-ref s i))]
    [else (wrong-type 'arrayp s)]))
(defprims [substring el-substring])

(defprim (edom--set-substring v s from [to '()])
  (el-concat (list (el-substring s 0 from) v (if (null? to) "" (el-substring s to)))))

(defprim (string . chars) (list->string (map code->char chars)))
(defprim (make-string n c . _) (make-string n (code->char c)))
(defprim (string-to-list s) (for/list ([c (in-string (str s))]) (char->integer c)))
(defprim (string-to-vector s) (for/vector ([c (in-string (str s))]) (char->integer c)))
(defprim (string-join strings [sep '()])
  (define parts (list-copy* strings))
  (define separator (if (null? sep) "" sep))
  (el-concat (if (null? parts) '() (cons (car parts) (append* (map (lambda (p) (list separator p)) (cdr parts)))))))
(defprim (mapconcat f seq [sep '()])
  (define p (resolve-function f))
  (define parts (map p (seq->list seq)))
  (define separator (if (null? sep) "" sep))
  (el-concat (if (null? parts) '() (cons (car parts) (append* (map (lambda (x) (list separator x)) (cdr parts)))))))
(defprim (string-reverse s) (list->string (reverse (string->list (str s)))))

(define (parse-number-prefix s base)
  (define t (string-trim s #px"[ \t]+" #:right? #f))
  (define (try rx convert)
    (define m (regexp-match rx t))
    (and m (convert (car m))))
  (cond
    [(= base 10)
     (or (try #px"^[+-]?(?:[0-9]+\\.[0-9]*(?:[eE][+-]?[0-9]+)?|\\.[0-9]+(?:[eE][+-]?[0-9]+)?|[0-9]+[eE][+-]?[0-9]+)"
              (lambda (m)
                ;; "1." and "1.e3" are integers followed by junk as far as Elisp is concerned
                ;; only when no digits follow the point and there is no exponent.
                (cond [(regexp-match? #px"^[+-]?[0-9]+\\.$" m)
                       (string->number (substring m 0 (sub1 (string-length m))))]
                      [else
                       (define fixed
                         (let* ([m (regexp-replace #rx"^\\+" m "")]
                                [m (regexp-replace #rx"^(-?)\\." m "\\10.")]
                                [m (regexp-replace #rx"\\.([eE]|$)" m ".0\\1")])
                           m))
                       (exact->inexact (string->number fixed 10))])))
         (try #px"^[+-]?[0-9]+" (lambda (m) (string->number (regexp-replace #rx"^\\+" m "") 10)))
         0)]
    [else
     (define digits (substring "0123456789abcdefghijklmnopqrstuvwxyz" 0 base))
     (define m (regexp-match (pregexp (format "^[+-]?[~a]+" digits)) (string-downcase t)))
     (if m (string->number (regexp-replace #rx"^\\+" (car m) "") base) 0)]))
(defprim (string-to-number s [base '()])
  (parse-number-prefix (str s) (if (null? base) 10 base)))

;; Comparison.
(define (fold-search?) (truthy? (cell-value (sym-cell 'case-fold-search))))
(defvar! 'case-fold-search 't)
(defvar! 'case-replace 't)

(defprim (string= a b) (bool (string=? (strsym a) (strsym b))))
(defprim (string-equal a b) (bool (string=? (strsym a) (strsym b))))
(defprim (string< a b) (bool (string<? (strsym a) (strsym b))))
(defprim (string-lessp a b) (bool (string<? (strsym a) (strsym b))))
(defprim (string> a b) (bool (string>? (strsym a) (strsym b))))
(defprim (string-greaterp a b) (bool (string>? (strsym a) (strsym b))))
(defprim (string-equal-ignore-case a b) (bool (string-ci=? (strsym a) (strsym b))))
(defprim (string-version-lessp a b) (bool (string<? (strsym a) (strsym b))))
(defprim (string-collate-lessp a b . _) (bool (string<? (strsym a) (strsym b))))
(defprim (string-collate-equalp a b . _) (bool (string=? (strsym a) (strsym b))))
(defprim (string-prefix-p prefix s [ignore-case '()])
  (bool (if (truthy? ignore-case)
            (string-prefix? (string-foldcase (str s)) (string-foldcase (str prefix)))
            (string-prefix? (str s) (str prefix)))))
(defprim (string-suffix-p suffix s [ignore-case '()])
  (bool (if (truthy? ignore-case)
            (string-suffix? (string-foldcase (str s)) (string-foldcase (str suffix)))
            (string-suffix? (str s) (str suffix)))))
(defprim (string-search needle haystack [start '()])
  (define from (if (null? start) 0 start))
  (unless (<= 0 from (string-length (str haystack))) (args-out-of-range haystack start))
  (define n (string-length (str needle)))
  (or (for/first ([i (in-range from (add1 (- (string-length haystack) n)))]
                  #:when (string=? needle (substring haystack i (+ i n))))
        i)
      '()))
(defprim (string-empty-p s) (bool (string=? (str s) "")))
(defprim (string-blank-p s) (if (regexp-match? #px"^[ \t\n\r]*$" (str s)) 0 '()))
(defprim (string-remove-prefix prefix s)
  (if (string-prefix? (str s) (str prefix)) (el-substring s (string-length prefix)) s))
(defprim (string-remove-suffix suffix s)
  (if (string-suffix? (str s) (str suffix)) (el-substring s 0 (- (string-length s) (string-length suffix))) s))
(defprim (string-chop-newline s) (if (string-suffix? (str s) "\n") (el-substring s 0 (sub1 (string-length s))) s))
(defprim (string-replace from to s)
  (when (string=? (str from) "") (signal 'wrong-length-argument (list 0)))
  (string-replace (str s) from (str to)))
(defprim (string-pad s len [padding '()] [start '()])
  (define n (string-length (str s)))
  (define pad (make-string (max 0 (- len n)) (if (null? padding) #\space (code->char padding))))
  (if (truthy? start) (string-append pad s) (string-append s pad)))
(defprim (string-lines s [omit-nulls '()] . _)
  (define parts (regexp-split #rx"\n" (str s)))
  (define trimmed (if (and (pair? parts) (string=? (last parts) "") (pair? (cdr parts)))
                      (drop-right parts 1)
                      parts))
  (if (truthy? omit-nulls) (filter (lambda (p) (not (string=? p ""))) trimmed) trimmed))
(defprim (truncate-string-to-width s width . _)
  (if (> (string-length (str s)) width) (el-substring s 0 width) s))
(defprim (string-distance a b . _)
  ;; Levenshtein distance.
  (define n (string-length (str a)))
  (define m (string-length (str b)))
  (define row (build-vector (add1 m) values))
  (for ([i (in-range 1 (add1 n))])
    (define prev (vector-ref row 0))
    (vector-set! row 0 i)
    (for/fold ([diag prev]) ([j (in-range 1 (add1 m))])
      (define up (vector-ref row j))
      (vector-set! row j (min (add1 up)
                              (add1 (vector-ref row (sub1 j)))
                              (+ diag (if (char=? (string-ref a (sub1 i)) (string-ref b (sub1 j))) 0 1))))
      up))
  (vector-ref row m))

(defprim (compare-strings s1 start1 end1 s2 start2 end2 [ignore-case '()])
  (define (bound v default n) (if (null? v) default (min v n)))
  (define a (substring (str s1) (bound start1 0 (string-length s1)) (bound end1 (string-length s1) (string-length s1))))
  (define b (substring (str s2) (bound start2 0 (string-length s2)) (bound end2 (string-length s2) (string-length s2))))
  (define (norm c) (if (truthy? ignore-case) (char-upcase c) c))
  (let loop ([i 0])
    (cond
      [(and (= i (string-length a)) (= i (string-length b))) 't]
      [(= i (string-length a)) (- (add1 i))]
      [(= i (string-length b)) (add1 i)]
      [else
       (define x (norm (string-ref a i)))
       (define y (norm (string-ref b i)))
       (cond [(char<? x y) (- (add1 i))]
             [(char>? x y) (add1 i)]
             [else (loop (add1 i))])])))

(defprim (assoc-string key alist [case-fold '()])
  (define k (strsym key))
  (define same? (if (truthy? case-fold) string-ci=? string=?))
  (let loop ([l alist])
    (cond [(pair? l)
           (define el (car l))
           (define ek (if (pair? el) (car el) el))
           (if (and (or (string? ek) (el-symbol? ek)) (same? k (strsym ek)))
               el
               (loop (cdr l)))]
          [else '()])))

;; ---------------------------------------------------------------------------------------------
;; Match data: the flat list (start0 end0 start1 end1 ...) that `match-data` returns, with nil
;; for groups that did not take part. Positions are 0-based for strings and 1-based for buffers,
;; as in Emacs.

(define match-data '())
(define (get-match-data) match-data)
(define (set-match-data! md) (set! match-data md))

(define (positions->match-data positions offset)
  ;; Drop trailing groups that did not match.
  (define trimmed
    (let loop ([ps (reverse positions)])
      (if (and (pair? ps) (not (car ps))) (loop (cdr ps)) (reverse ps))))
  (append* (for/list ([p (in-list trimmed)])
             (if p (list (+ offset (car p)) (+ offset (cdr p))) (list '() '())))))

(define (match-in-string! positions [offset 0])
  (set! match-data (positions->match-data positions offset)))

(define (match-ref n)
  (unless (exact-nonnegative-integer? n) (args-out-of-range n))
  (let loop ([md match-data] [k n])
    (cond [(not (and (pair? md) (pair? (cdr md)))) (values '() '())]
          [(zero? k) (values (car md) (cadr md))]
          [else (loop (cddr md) (sub1 k))])))

(defprim (match-beginning n) (let-values ([(a b) (match-ref n)]) a))
(defprim (match-end n) (let-values ([(a b) (match-ref n)]) b))
(defprim (match-data . _) (list-copy* match-data))
(defprim (set-match-data md . _)
  (unless (or (pair? md) (null? md)) (wrong-type 'listp md))
  (set! match-data (list-copy* md))
  '())
(defprim (edom--save-match-data thunk)
  (define saved match-data)
  (dynamic-wind void
                (lambda () (funcall thunk))
                (lambda () (set! match-data saved))))

;; Set by buffer.rkt: returns the text a buffer match refers to, for match-string without a
;; string argument.
(define match-string-source (box (lambda (start end) (signal 'error (list "No buffer for match-string")))))

(define (el-match-string n [s '()])
  (define-values (a b) (match-ref n))
  (cond [(null? a) '()]
        [(string? s)
         (unless (<= 0 a b (string-length s)) (args-out-of-range s a b))
         (el-substring s a b)]
        [else ((unbox match-string-source) a b)]))
(defprim (match-string n [s '()]) (el-match-string n s))
(defprim (match-string-no-properties n [s '()])
  (define v (el-match-string n s))
  (if (string? v) (string-copy v) v))

(define (el-string-match rx-string s start set?)
  (define n (string-length (str s)))
  (define from (cond [(null? start) 0]
                     [(not (exact-integer? start)) (wrong-type 'integerp start)]
                     [(< start 0) (+ n start)]
                     [else start]))
  (unless (<= 0 from n) (args-out-of-range s start))
  (define rx (compile-emacs-regexp rx-string (fold-search?)))
  (define m (regexp-search rx s from))
  (cond [m (when set? (match-in-string! m)) (caar m)]
        [else '()]))
(defprim (string-match rx s [start '()] [inhibit '()])
  (el-string-match rx s start (not (truthy? inhibit))))
(defprim (string-match-p rx s [start '()])
  (el-string-match rx s start #f))
(defprims [regexp-quote el-regexp-quote])

;; Case pattern of replaced text: 'upper, 'capitalized or #f.
(define (case-pattern text)
  (define letters (filter char-alphabetic? (string->list text)))
  (define words (regexp-match* #px"(?:\\p{L}|\\p{N})+" text))
  (define (initial-upper? w)
    (let ([c (string-ref w 0)]) (and (char-alphabetic? c) (char-upper-case? c))))
  (cond
    [(null? letters) #f]
    [(not (ormap char-upper-case? letters)) #f]
    [(and (andmap (lambda (c) (not (char-lower-case? c))) letters)
          ;; All upper case, unless every word is a single letter.
          (ormap (lambda (w) (> (string-length w) 1)) words))
     'upper]
    [(andmap initial-upper? (filter (lambda (w) (char-alphabetic? (string-ref w 0))) words))
     'capitalized]
    [else #f]))

;; Expand NEWTEXT for the current match data. `text-of` maps (start end) to matched text.
(define (expand-replacement newtext fixedcase? literal? text-of)
  (define-values (mb me) (match-ref 0))
  (define expanded
    (cond
      [literal? newtext]
      [else
       (define out (open-output-string))
       (define n (string-length newtext))
       (let loop ([i 0])
         (when (< i n)
           (define c (string-ref newtext i))
           (cond
             [(and (char=? c #\\) (< (add1 i) n))
              (define d (string-ref newtext (add1 i)))
              (cond
                [(char=? d #\&) (write-string (text-of mb me) out)]
                [(char<=? #\0 d #\9)
                 (define-values (a b) (match-ref (- (char->integer d) 48)))
                 (unless (null? a) (write-string (text-of a b) out))]
                [(char=? d #\\) (write-char #\\ out)]
                [(char=? d #\?) (write-string "\\?" out)]
                [else (signal 'error (list "Invalid use of `\\' in replacement text"))])
              (loop (+ i 2))]
             [(char=? c #\\) (signal 'error (list "Invalid use of `\\' in replacement text"))]
             [else (write-char c out) (loop (add1 i))])))
       (get-output-string out)]))
  (cond
    [fixedcase? expanded]
    [else
     (case (case-pattern (text-of mb me))
       [(upper) (string-map* char-upcase expanded)]
       [(capitalized) (capitalize-string expanded #f)]
       [else expanded])]))

(define (replace-match-in-string newtext fixedcase? literal? s subexp)
  (define-values (a b) (match-ref (if (null? subexp) 0 subexp)))
  (when (null? a) (signal 'error (list "replace-match subexpression does not exist" subexp)))
  (unless (<= 0 a b (string-length s)) (args-out-of-range a b))
  (define replacement
    (expand-replacement newtext fixedcase? literal?
                        (lambda (x y) (substring s x y))))
  (el-concat (list (el-substring s 0 a) replacement (el-substring s b))))

(provide (protect-out replace-match-buffer))
;; Set by buffer.rkt.
(define replace-match-buffer (box #f))

(defprim (replace-match newtext [fixedcase '()] [literal '()] [s '()] [subexp '()])
  (str newtext)
  (cond [(string? s) (replace-match-in-string newtext (truthy? fixedcase) (truthy? literal) s subexp)]
        [else ((unbox replace-match-buffer) newtext (truthy? fixedcase) (truthy? literal) subexp)]))

(defprim (replace-regexp-in-string regexp rep s [fixedcase '()] [literal '()] [subexp '()] [start '()])
  (str s)
  (define rx (compile-emacs-regexp regexp (fold-search?)))
  (define n (string-length s))
  (define from (if (null? start) 0 start))
  (define saved match-data)
  (define parts
    (let loop ([pos from] [acc '()])
      (define m (and (<= pos n) (regexp-search rx s pos)))
      (cond
        [(not m) (reverse (cons (el-substring s pos) acc))]
        [else
         (define mb (caar m))
         ;; An empty match consumes the following character so the scan advances.
         (define me (if (= (cdar m) mb) (min n (add1 mb)) (cdar m)))
         (define piece (substring s mb me))
         ;; Match data is relative to the matched text while REP runs.
         (define local (regexp-search rx piece 0))
         (if (and local (= (caar local) 0))
             (match-in-string! local)
             (match-in-string! m (- mb)))
         (define new
           (replace-match-in-string
            (if (string? rep) rep (let ([r (funcall rep piece)]) (str r)))
            (truthy? fixedcase) (truthy? literal) piece subexp))
         (define acc* (list* new (el-substring s pos mb) acc))
         (if (>= me n)
             (reverse acc*)
             (loop me acc*))])))
  (set! match-data saved)
  (el-concat parts))

(defprim (split-string s [separators '()] [omit-nulls '()] [trim '()])
  (str s)
  (define keep-nulls? (not (if (null? separators) #t (truthy? omit-nulls))))
  (define rx (compile-emacs-regexp (if (null? separators) "[ \f\t\n\r\v]+" separators) (fold-search?)))
  (define n (string-length s))
  (define (finish piece)
    (if (null? trim)
        piece
        (trim-string piece trim trim)))
  (define pieces
    (let loop ([start 0] [first? #t] [acc '()])
      (define from (if (and (not first?) (< start n)) #f start))
      ;; After a match, an empty match at the same place is not allowed; retry one further on.
      (define m
        (let ([m (regexp-search rx s start)])
          (if (and m (not first?) (= (caar m) start) (= (cdar m) start) (< start n))
              (regexp-search rx s (add1 start))
              m)))
      (cond
        [(and m (< start n))
         (loop (cdar m) #f (cons (el-substring s start (caar m)) acc))]
        [else (reverse (cons (el-substring s start n) acc))])))
  (define saved match-data)
  (define result
    (for*/list ([p (in-list pieces)]
                [t (in-value (finish p))]
                #:when (or keep-nulls? (> (string-length t) 0)))
      t))
  (set! match-data saved)
  result)

(define (trim-string s left right)
  (define lrx (and left (compile-emacs-regexp (string-append "\\`\\(?:" left "\\)") #f)))
  (define rrx (and right (compile-emacs-regexp (string-append "\\(?:" right "\\)\\'") #f)))
  (define a (let ([m (and lrx (regexp-search lrx s 0))]) (if m (cdar m) 0)))
  (define b (let ([m (and rrx (regexp-search rrx s a))]) (if m (caar m) (string-length s))))
  (if (and (= a 0) (= b (string-length s))) s (el-substring s a b)))
(define default-trim "[ \t\n\r]+")
(defprim (string-trim s [left '()] [right '()])
  (trim-string (str s) (if (null? left) default-trim left) (if (null? right) default-trim right)))
(defprim (string-trim-left s [rx '()])
  (trim-string (str s) (if (null? rx) default-trim rx) #f))
(defprim (string-trim-right s [rx '()])
  (trim-string (str s) #f (if (null? rx) default-trim rx)))
(defprim (string-clean-whitespace s)
  ;; Runs of whitespace (Unicode's, as the syntax table's) become one space.
  (string-join (filter (lambda (w) (not (string=? w "")))
                       (regexp-split #px"(?:\\p{Zs}|[\t\n\r\f\v])+" (str s)))
               " "))

;; A character alternative matching exactly CHARS: ] first, ^ not first, - last.
(define (char-class-of chars)
  (define sorted (sort (remove-duplicates chars) char<?))
  (define plain (filter (lambda (c) (not (memv c '(#\] #\^ #\-)))) sorted))
  (define body (string-append (if (memv #\] sorted) "]" "")
                              (list->string plain)
                              (if (memv #\^ sorted) "^" "")
                              (if (memv #\- sorted) "-" "")))
  (if (and (= (string-length body) 1) (char=? (string-ref body 0) #\^)) "\\^"
      (string-append "[" body "]")))

;; regexp-opt: an alternation of the quoted strings, longest first.
(defprim (regexp-opt strings [paren '()])
  (define sorted (sort (remove-duplicates (map str (list-copy* strings)))
                       (lambda (a b) (> (string-length a) (string-length b)))))
  (define body
    (cond
      ;; No strings: a regexp that matches nothing.
      [(null? sorted) "\\`a\\`"]
      ;; Single characters: a character alternative.
      [(and (pair? (cdr sorted)) (andmap (lambda (s) (= (string-length s) 1)) sorted))
       (char-class-of (map (lambda (s) (string-ref s 0)) sorted))]
      [else (string-join (map el-regexp-quote sorted) "\\|")]))
  (define bare? (and (pair? sorted) (pair? (cdr sorted))
                     (andmap (lambda (s) (= (string-length s) 1)) sorted)))
  (case paren
    [(words) (string-append "\\<\\(" body "\\)\\>")]
    [(symbols) (string-append "\\_<\\(" body "\\)\\_>")]
    [(()) (if bare? body (string-append "\\(?:" body "\\)"))]
    [else (string-append "\\(" body "\\)")]))
(defprim (regexp-opt-depth rx)
  (length (regexp-match* #rx"\\\\\\((?!\\?:)" rx)))
(defprim (regexp-opt-charset chars)
  (string-append "[" (list->string (map code->char (list-copy* chars))) "]"))
