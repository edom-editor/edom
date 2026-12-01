#lang racket/base
;; The control Lisp's library of Emacs functions that need nothing of the editor (decision
;; 0139): arithmetic, hash tables, vectors, sequences, strings and their regular expressions,
;; and file names. Each has Emacs's name, arguments and meaning; false is #f or '(), as
;; everywhere in the language (decision 0132).
;;
;; String regexps are Emacs's syntax, translated by elisp-lite's translator (its
;; regexp.rkt): `string-match` sets the match data that `match-beginning`, `match-end`,
;; `match-string` and `replace-match` read, as the buffer's searches (main.rkt) do.

(require (only-in racket/base [random racket-random])
         racket/list
         racket/math
         racket/string
         (only-in "../elisp-lite/regexp.rkt" compile-emacs-regexp regexp-search el-regexp-quote)
         (only-in "../runtime/package.rkt" current-package package-guarded?)
         "condition.rkt")

(provide
 ;; Arithmetic.
 (rename-out [emacs-/ /] [emacs-% %] [emacs-mod mod] [emacs-1+ 1+] [emacs-1- 1-]
             [emacs-floor floor] [emacs-ceiling ceiling] [emacs-round round]
             [emacs-truncate truncate])
 float expt sqrt exp log random
 natnump cl-plusp cl-minusp cl-evenp cl-oddp
 ;; Hash tables.
 make-hash-table gethash puthash remhash clrhash maphash hash-table-count hash-table-p
 hash-table-keys hash-table-values
 ;; Vectors and sequences.
 vector make-vector vectorp aref aset vconcat
 (rename-out [emacs-length length] [emacs-sort sort] [emacs-elt elt] [emacs-reverse reverse])
 seq-filter seq-remove seq-map seq-mapn seq-reduce seq-find seq-some seq-every-p seq-uniq
 seq-take seq-drop seq-contains-p seq-position seq-elt seq-length seq-empty-p seq-count
 nth nthcdr number-sequence
 ;; Strings.
 concat substring-no-properties split-string string-to-number number-to-string upcase
 downcase capitalize string-empty-p string-blank-p string-trim-left string-trim-right
 regexp-quote
 ;; Regexps on strings, and the match data.
 string-match string-match-p looking-at-string replace-regexp-in-string
 match-beginning match-end match-data set-match-data! match-string-of
 match-data* mdata-groups case-like
 ;; File names (no file is read: these are names).
 expand-file-name file-name-directory file-name-nondirectory file-name-extension
 file-name-sans-extension file-name-as-directory directory-file-name file-name-absolute-p
 abbreviate-file-name file-remote-p file-local-name)

(define (true? v) (and v (not (null? v))))

;; ---------------------------------------------------------------------------------------------
;; Arithmetic, as Emacs's: integers stay integers, `/` of integers truncates toward zero.

(define (number-arg who v)
  (cond [(real? v) v]
        [(char? v) (char->integer v)]
        [else (raise-argument-error who "number-or-marker-p" v)]))

(define (arith-error who)
  (raise (exn:fail:contract:divide-by-zero (format "~a: Arithmetic error" who)
                                           (current-continuation-marks))))

(define (emacs-/ a . more)
  (define all (map (lambda (x) (number-arg '/ x)) (cons a more)))
  (cond
    [(null? more)
     (define x (car all))
     (cond [(and (exact-integer? x) (zero? x)) (arith-error '/)]
           [(exact-integer? x) (quotient 1 x)]
           [else (/ 1.0 (exact->inexact x))])]
    [(andmap exact-integer? all)
     (for/fold ([acc (car all)]) ([d (in-list (cdr all))])
       (when (zero? d) (arith-error '/))
       (quotient acc d))]
    [else (for/fold ([acc (exact->inexact (car all))]) ([d (in-list (cdr all))])
            (/ acc (exact->inexact d)))]))

;; (% A B): the remainder, of integers, with A's sign; (mod A B): with B's, also of floats.
(define (emacs-% a b)
  (unless (and (exact-integer? a) (exact-integer? b))
    (raise-argument-error '% "integer-or-marker-p" (if (exact-integer? a) b a)))
  (when (zero? b) (arith-error '%))
  (remainder a b))
(define (emacs-mod a b)
  (if (and (exact-integer? a) (exact-integer? b))
      (if (zero? b) (arith-error 'mod) (modulo a b))
      (let* ([x (exact->inexact a)] [y (exact->inexact b)])
        (- x (* y (floor (/ x y)))))))

(define (emacs-1+ n) (+ (number-arg '1+ n) 1))
(define (emacs-1- n) (- (number-arg '1- n) 1))

;; (floor N [DIVISOR]) and the others answer integers, as Emacs's do.
(define ((rounder who f) n [divisor #f])
  (define x (number-arg who n))
  (define d (and (true? divisor) (number-arg who divisor)))
  (when (and d (zero? d)) (arith-error who))
  (define q (if d (/ x d) x))
  (exact-integer-of (f q)))
(define (exact-integer-of x) (if (exact? x) x (inexact->exact x)))
(define emacs-floor (rounder 'floor floor))
(define emacs-ceiling (rounder 'ceiling ceiling))
(define emacs-truncate (rounder 'truncate truncate))
;; Halves go to the even integer, as Emacs's `round` of a float does.
(define emacs-round (rounder 'round round))
(define (float n) (exact->inexact (number-arg 'float n)))
;; (random [LIMIT]): an integer from 0 to LIMIT-1; with no LIMIT, any up to 2^32.
;; Above Racket's largest limit, digits in that base are drawn, and the top of their range
;; that would favour small answers is drawn again, so that every answer is as likely.
;; `(random t)` seeds the generator anew first, as Emacs's does.
(define random-base 4294967087)
(define (random [limit #f])
  (cond
    [(exact-positive-integer? limit)
     (if (<= limit random-base) (racket-random limit) (uniform-below limit))]
    [else
     (when (eq? limit #t)
       (random-seed (modulo (+ (current-milliseconds) (current-process-milliseconds)) 2147483647)))
     (racket-random random-base)]))
(define (uniform-below limit)
  (define-values (span digits)
    (let loop ([span 1] [k 0])
      (if (>= span limit) (values span k) (loop (* span random-base) (add1 k)))))
  (define top (* limit (quotient span limit)))
  (let loop ()
    (define x (for/fold ([x 0]) ([_ (in-range digits)])
                (+ (* x random-base) (racket-random random-base))))
    (if (< x top) (modulo x limit) (loop))))
(define (natnump v) (exact-nonnegative-integer? v))
(define (cl-plusp n) (positive? n))
(define (cl-minusp n) (negative? n))
(define (cl-evenp n) (even? n))
(define (cl-oddp n) (odd? n))

;; ---------------------------------------------------------------------------------------------
;; Hash tables, as Emacs's: (make-hash-table :test 'equal), `eql` by default.

(define (make-hash-table . args)
  (define test
    (let loop ([a args])
      (cond [(null? a) 'eql]
            [(and (eq? (car a) ':test) (pair? (cdr a))) (cadr a)]
            [(pair? (cdr a)) (loop (cddr a))]
            [else 'eql])))
  (case test
    [(equal) (make-hash)]
    [(eq) (make-hasheq)]
    [(eql) (make-hasheqv)]
    [else (raise-arguments-error 'make-hash-table "the :test is eq, eql or equal" "test" test)]))

(define (check-table who t) (unless (hash? t) (raise-argument-error who "hash-table-p" t)))
(define (gethash key table [default #f])
  (check-table 'gethash table)
  (hash-ref table key default))
(define (puthash key value table)
  (check-table 'puthash table)
  (hash-set! table key value)
  value)
(define (remhash key table) (check-table 'remhash table) (hash-remove! table key) '())
(define (clrhash table) (check-table 'clrhash table) (hash-clear! table) table)
(define (maphash f table)
  (check-table 'maphash table)
  (for ([(k v) (in-hash table)]) (f k v))
  '())
(define (hash-table-count table) (check-table 'hash-table-count table) (hash-count table))
(define (hash-table-p v) (hash? v))
(define (hash-table-keys table) (check-table 'hash-table-keys table) (hash-keys table))
(define (hash-table-values table) (check-table 'hash-table-values table) (hash-values table))

;; ---------------------------------------------------------------------------------------------
;; Vectors and sequences. A sequence is a list, a vector or a string, as in Emacs.

(define (vectorp v) (vector? v))
(define (aref seq i)
  (cond [(vector? seq) (vector-ref seq i)]
        [(string? seq) (string-ref seq i)]
        [else (raise-argument-error 'aref "arrayp" seq)]))
(define (aset seq i v)
  (cond [(vector? seq) (vector-set! seq i v)]
        [(string? seq) (string-set! seq i v)]
        [else (raise-argument-error 'aset "arrayp" seq)])
  v)
(define (vconcat . seqs) (list->vector (append-map seq->list seqs)))

(define (seq->list s)
  (cond [(list? s) s]
        [(vector? s) (vector->list s)]
        [(string? s) (string->list s)]
        [else (raise-argument-error 'seq "sequencep" s)]))
;; A list made back into the kind of sequence `like` is.
(define (like s items)
  (cond [(vector? s) (list->vector items)]
        [(string? s) (list->string items)]
        [else items]))

(define (emacs-length s)
  (cond [(list? s) (length s)]
        [(vector? s) (vector-length s)]
        [(string? s) (string-length s)]
        [(hash? s) (raise-argument-error 'length "sequencep" s)]
        [else (raise-argument-error 'length "sequencep" s)]))
(define (emacs-reverse s) (like s (reverse (seq->list s))))
(define (emacs-elt s i) (if (list? s) (nth i s) (list-ref (seq->list s) i)))

;; (sort SEQ PREDICATE), Emacs's: a new sorted sequence of the same kind, stable.
(define (emacs-sort s less?)
  (like s (sort (seq->list s) (lambda (a b) (true? (less? a b))))))

(define (seq-filter pred s) (filter (lambda (x) (true? (pred x))) (seq->list s)))
(define (seq-remove pred s) (filter (lambda (x) (not (true? (pred x)))) (seq->list s)))
(define (seq-map f s) (map f (seq->list s)))
(define (seq-mapn f s . more) (apply map f (seq->list s) (map seq->list more)))
(define (seq-reduce f s initial) (foldl (lambda (x acc) (f acc x)) initial (seq->list s)))
(define (seq-find pred s [default #f])
  (or (for/first ([x (in-list (seq->list s))] #:when (true? (pred x))) x) default))
(define (seq-some pred s)
  (for/or ([x (in-list (seq->list s))]) (let ([v (pred x)]) (and (true? v) v))))
(define (seq-every-p pred s) (for/and ([x (in-list (seq->list s))]) (true? (pred x))))
(define (seq-uniq s [test equal?]) (remove-duplicates (seq->list s) (lambda (a b) (true? (test a b)))))
(define (seq-take s n) (like s (take (seq->list s) (max 0 (min n (emacs-length s))))))
(define (seq-drop s n) (like s (drop (seq->list s) (max 0 (min n (emacs-length s))))))
(define (seq-contains-p s elt [test equal?])
  (for/or ([x (in-list (seq->list s))]) (true? (test x elt))))
(define (seq-position s elt [test equal?])
  (for/first ([x (in-list (seq->list s))] [i (in-naturals)] #:when (true? (test x elt))) i))
(define (seq-elt s i) (emacs-elt s i))
(define (seq-length s) (emacs-length s))
(define (seq-empty-p s) (zero? (emacs-length s)))
(define (seq-count pred s) (for/sum ([x (in-list (seq->list s))]) (if (true? (pred x)) 1 0)))
;; A negative N counts as 0, as Emacs's do.
(define (nth n lst) (let ([n (max n 0)]) (if (< n (length lst)) (list-ref lst n) '())))
(define (nthcdr n lst) (let ([n (max n 0)]) (if (<= n (length lst)) (drop lst n) '())))
;; (number-sequence FROM [TO SEP]): FROM to TO, inclusive, as Emacs's: (FROM) without TO
;; or when TO is FROM; a SEP of 0 otherwise would never end, and is an error, as in Emacs.
(define (number-sequence from [to #f] [sep 1])
  (define step (if (true? sep) sep 1))
  (cond [(or (not (true? to)) (= from to)) (list from)]
        [(zero? step)
         (signal-condition 'args-out-of-range
                           (format "number-sequence: Args out of range: ~a, ~a, ~a" from to step))]
        [else
         (let loop ([i 0] [acc '()])
           (define x (+ from (* i step)))
           (if (if (positive? step) (<= x to) (>= x to))
               (loop (add1 i) (cons x acc))
               (reverse acc)))]))

;; ---------------------------------------------------------------------------------------------
;; Strings

(define (concat . seqs)
  (apply string-append (for/list ([s (in-list seqs)])
                         (if (string? s) s (list->string (seq->list s))))))
(define (substring-no-properties s [from 0] [to #f]) (substring s from (or to (string-length s))))
;; (string-to-number STRING [BASE]), Emacs's: the number at the start of STRING after
;; blanks, 0 if none. In base 10 a float has a fraction or an exponent ("1." is the integer
;; 1); in any other BASE (2 to 16) only an integer is read, in that base's digits.
(define (string-to-number s [base 10])
  (define b (if (true? base) base 10))
  (unless (and (exact-integer? b) (<= 2 b 16))
    (signal-condition 'args-out-of-range (format "string-to-number: Args out of range: ~a" b)))
  (define text (regexp-replace #px"^[ \t\n\f\r]*" s ""))
  (define (sign-off m) (regexp-replace #rx"^\\+" m ""))
  (cond
    [(= b 10)
     (cond
       [(regexp-match #px"^[-+]?(?:[0-9]+\\.[0-9]+(?:[eE][-+]?[0-9]+)?|[0-9]+[eE][-+]?[0-9]+|\\.[0-9]+(?:[eE][-+]?[0-9]+)?)" text)
        => (lambda (m) (exact->inexact (string->number (sign-off (regexp-replace #rx"^([-+]?)\\." (car m) "\\10.")) 10)))]
       [(regexp-match #px"^[-+]?[0-9]+" text)
        => (lambda (m) (string->number (sign-off (car m)) 10))]
       [else 0])]
    [else
     (define digits (substring "0123456789abcdef" 0 b))
     (define m (regexp-match (pregexp (format "^[-+]?[~a]+" digits)) (string-downcase text)))
     (if m (string->number (sign-off (car m)) b) 0)]))
(define (number-to-string n) (if (exact-integer? n) (number->string n) (number->string (exact->inexact n))))
(define (upcase v) (if (char? v) (char-upcase v) (string-upcase v)))
(define (downcase v) (if (char? v) (char-downcase v) (string-downcase v)))
(define (capitalize v) (if (char? v) (char-upcase v) (string-titlecase v)))
(define (string-empty-p s) (equal? s ""))
(define (string-blank-p s) (regexp-match? #px"^[ \t\n\r]*$" s))
;; (string-trim-left STRING [REGEXP]), Emacs's subr-x: REGEXP is whitespace by default.
(define (string-trim-left s [rx #f])
  (regexp-replace (compile-regexp 'string-trim-left (string-append "\\`\\(?:" (if (true? rx) rx "[ \t\n\r]+") "\\)") #f) s ""))
(define (string-trim-right s [rx #f])
  (regexp-replace (compile-regexp 'string-trim-right (string-append "\\(?:" (if (true? rx) rx "[ \t\n\r]+") "\\)\\'") #f) s ""))
(define (regexp-quote s) (el-regexp-quote s))

;; (split-string STRING [SEPARATORS OMIT-NULLS TRIM]), Emacs's: SEPARATORS an Emacs regexp,
;; whitespace by default, and then empty pieces are left out.
(define (split-string s [separators #f] [omit-nulls #f] [trim #f])
  (define default? (not (true? separators)))
  (define rx (compile-regexp 'split-string (if default? "[ \f\t\n\r\v]+" separators) #f))
  (define pieces
    (let loop ([start 0] [from 0] [out '()])
      (define m (and (<= from (string-length s)) (regexp-search rx s from)))
      (cond
        [(or (not m) (and (= (caar m) (cdar m)) (>= (caar m) (string-length s))))
         (reverse (cons (substring s start) out))]
        [(= (caar m) (cdar m)) (loop start (add1 (caar m)) out)]
        [else (loop (cdar m) (cdar m) (cons (substring s start (caar m)) out))])))
  (define trimmed
    (if (true? trim)
        (let ([t (compile-regexp 'split-string (string-append "\\`\\(?:" trim "\\)\\|\\(?:" trim "\\)\\'") #f)])
          (map (lambda (p) (regexp-replace* (car (list t)) p "")) pieces))
        pieces))
  (if (or default? (true? omit-nulls)) (filter (lambda (p) (not (equal? p ""))) trimmed) trimmed))

;; ---------------------------------------------------------------------------------------------
;; The match data: what the last successful match found, as Emacs keeps it. For a string,
;; offsets into it (0-based, as Emacs's string positions are); for the buffer, buffer
;; positions (1-based). Each group is (START . END), or #f for a group that did not match.

;;
;; Each principal has its own match data: the owner's code (every init file, what they
;; require, edom's own Lisp) shares one, and each guarded package (named by
;; `current-package`) and remote control has its own, so one never sees what another
;; matched (R111).

(struct mdata (groups string) #:transparent)
(define match-data-by-principal (make-hash)) ; principal (#f: the owner) -> mdata
(define (current-match-box)
  (define p (let ([p (current-package)]) (and p (package-guarded? p) p)))
  (or (hash-ref match-data-by-principal p #f)
      (let ([b (box #f)]) (hash-set! match-data-by-principal p b) b)))
(define (set-match-data! groups string) (set-box! (current-match-box) (mdata groups string)))
(define (match-data*) (unbox (current-match-box)))

(define (group who n)
  (define m (match-data*))
  (cond [(not m) #f]
        [(< n (vector-length (mdata-groups m))) (vector-ref (mdata-groups m) n)]
        [else #f]))
(define (match-beginning n) (let ([g (group 'match-beginning n)]) (and g (car g))))
(define (match-end n) (let ([g (group 'match-end n)]) (and g (cdr g))))
;; (match-data): the positions as Emacs's list, (START0 END0 START1 END1 ...).
(define (match-data)
  (define m (match-data*))
  (if m
      (apply append (for/list ([g (in-vector (mdata-groups m))])
                      (if g (list (car g) (cdr g)) (list '() '()))))
      '()))
;; The text of group N of the last match in STRING (a string match): main.rkt's
;; `match-string` asks the buffer for a buffer match.
(define (match-string-of n s)
  (define g (group 'match-string n))
  (and g (substring s (car g) (cdr g))))

(define (fold-case? fold) (true? fold))

;; (string-match REGEXP STRING [START]): where REGEXP first matches STRING from START, or
;; nil; sets the match data. `case-fold` is the setting case-fold-search, read by main.rkt.
(define (string-match regexp s [start #f] #:fold [fold #t] #:set? [set? #t])
  (unless (string? regexp) (raise-argument-error 'string-match "stringp" regexp))
  (unless (string? s) (raise-argument-error 'string-match "stringp" s))
  (define from (if (true? start) (if (negative? start) (+ (string-length s) start) start) 0))
  (define m (regexp-search (compile-regexp 'string-match regexp fold) s from))
  (cond
    [m (when set? (set-match-data! (list->vector m) s)) (caar m)]
    [else #f]))
(define (string-match-p regexp s [start #f] #:fold [fold #t])
  (string-match regexp s start #:fold fold #:set? #f))
;; Whether REGEXP matches STRING at offset AT (for looking-at in a temporary buffer).
(define (looking-at-string regexp s at #:fold [fold #t])
  (define m (regexp-search (compile-regexp 'looking-at regexp fold) s at))
  (and m (= (caar m) at) m))

;; The longest string regexp the string functions take (control-library R110), as the
;; core's searches take.
(define string-regexp-limit 65536)

;; elisp-lite's translator signals an Elisp condition for a bad regexp; here it is an error.
(define (compile-regexp who regexp fold)
  (when (and (string? regexp) (> (string-utf-8-length regexp) string-regexp-limit))
    (signal-condition 'invalid-regexp
                      (format "~a: Invalid regexp: longer than ~a bytes"
                              who string-regexp-limit)))
  (with-handlers ([(lambda (e) (not (exn:break? e)))
                   (lambda (e)
                     (signal-condition 'invalid-regexp
                                       (format "~a: Invalid regexp ~s" who regexp)))])
    (compile-emacs-regexp regexp (fold-case? fold))))

;; (replace-regexp-in-string REGEXP REP STRING [FIXEDCASE LITERAL SUBEXP START]): every
;; match of REGEXP in STRING replaced by REP, a string (with \& and \N unless LITERAL) or a
;; function of the match.
(define (replace-regexp-in-string regexp rep s [fixedcase #f] [literal #f] [subexp #f]
                                  [start #f] #:fold [fold #t])
  (define rx (compile-regexp 'replace-regexp-in-string regexp fold))
  (define out (open-output-string))
  (define n (if (true? subexp) subexp 0))
  (let loop ([from (if (true? start) start 0)] [copied (if (true? start) start 0)])
    (define m (and (<= from (string-length s)) (regexp-search rx s from)))
    (cond
      [(not m) (write-string (substring s copied) out)]
      [else
       (define groups (list->vector m))
       (define g (vector-ref groups n))
       (set-match-data! groups s)
       (define expanded
         (if (procedure? rep)
             (rep (substring s (caar m) (cdar m)))
             (expand-replacement rep groups s (true? literal))))
       ;; Unless FIXEDCASE, the case of the text replaced, as `replace-match`'s rule.
       (define replacement
         (if (true? fixedcase) expanded (case-like (substring s (car g) (cdr g)) expanded)))
       (write-string (substring s copied (car g)) out)
       (write-string replacement out)
       (define next (if (= (caar m) (cdar m)) (add1 (cdar m)) (cdar m)))
       (when (and (= (caar m) (cdar m)) (< (cdar m) (string-length s)))
         (write-string (substring s (cdr g) (min (string-length s) next)) out))
       (if (>= next (add1 (string-length s)))
           (void)
           (loop next (if (= (caar m) (cdar m)) (min (string-length s) next) (cdr g))))]))
  (get-output-string out))

;; TEXT in the case of REPLACED, `replace-match`'s rule (Emacs's, for the whole text): when
;; REPLACED has a letter and is all capitals, TEXT in capitals; when it is capitalized, TEXT
;; capitalized; else TEXT as it is.
(define (case-like replaced text)
  (cond
    [(not (regexp-match? #px"[[:alpha:]]" replaced)) text]
    [(equal? replaced (string-upcase replaced)) (string-upcase text)]
    [(equal? replaced (string-titlecase replaced)) (string-titlecase text)]
    [else text]))

;; REP with \& (the whole match), \N (group N) and \\ expanded, unless LITERAL. TEXT-OF
;; gives a group's text.
(provide expand-replacement)
(define (expand-replacement rep groups s literal? [text-of #f])
  (define (text n)
    (define g (and (< n (vector-length groups)) (vector-ref groups n)))
    (cond [(not g) ""]
          [text-of (text-of g)]
          [else (substring s (car g) (cdr g))]))
  (if literal?
      rep
      (regexp-replace* #rx"\\\\([&0-9\\\\])" rep
                       (lambda (all c)
                         (cond [(equal? c "&") (text 0)]
                               [(equal? c "\\") "\\"]
                               [else (text (string->number c))])))))

;; ---------------------------------------------------------------------------------------------
;; File names, as Emacs's: strings in, strings out, no file read.

(define (home) (path->string (find-system-path 'home-dir)))

;; (expand-file-name NAME [DEFAULT-DIRECTORY]): NAME absolute, `~` the home directory,
;; `.` and `..` resolved, relative to DEFAULT-DIRECTORY (the current directory without).
(define (expand-file-name name [dir #f])
  (unless (string? name) (raise-argument-error 'expand-file-name "stringp" name))
  (define (tilde n)
    (cond [(equal? n "~") (home)]
          [(regexp-match? #rx"^~/" n) (string-append (home) (substring n 2))]
          [else n]))
  (define base
    (tilde (if (true? dir) dir (path->string (current-directory)))))
  (define full (let ([n (tilde name)])
                 (if (absolute-path? n) n (string-append (file-name-as-directory base) n))))
  (define simple (path->string (simplify-path (string->path full) #f)))
  ;; A directory's name keeps its slash only if NAME had one.
  (if (and (regexp-match? #rx"/$" simple) (not (regexp-match? #rx"/$" name)) (not (equal? simple "/")))
      (substring simple 0 (sub1 (string-length simple)))
      simple))

(define (file-name-directory name)
  (define m (regexp-match #rx"^(.*/)[^/]*$" name))
  (and m (cadr m)))
(define (file-name-nondirectory name)
  (define m (regexp-match #rx"([^/]*)$" name))
  (cadr m))
;; (file-name-extension FILE [PERIOD]): the extension after the last dot of the last part,
;; nil if none; with PERIOD, with the dot.
(define (file-name-extension name [period #f])
  (define base (file-name-nondirectory name))
  (define m (regexp-match #rx"^.+(\\.([^.]*))$" base))
  (cond [(not m) (if (true? period) "" #f)]
        [(true? period) (cadr m)]
        [else (caddr m)]))
(define (file-name-sans-extension name)
  (define base (file-name-nondirectory name))
  (define m (regexp-match #rx"^(.+)\\.[^.]*$" base))
  (if m (string-append (or (file-name-directory name) "") (cadr m)) name))
(define (file-name-as-directory name)
  (cond [(equal? name "") "./"]
        [(regexp-match? #rx"/$" name) name]
        [else (string-append name "/")]))
(define (directory-file-name name)
  (if (and (> (string-length name) 1) (regexp-match? #rx"/$" name))
      (regexp-replace #rx"/+$" name "")
      name))
(define (file-name-absolute-p name) (or (absolute-path? name) (regexp-match? #rx"^~" name)))

;; Remote file names, as TRAMP writes them (spec/platform/remote-files.md §3.4, R1 to R3):
;; `/METHOD:[USER@]HOST[#PORT]:LOCALNAME`, hops joined by `|`. Names only: nothing connects.
(define remote-hop-rx #px"^([A-Za-z0-9-]+):(?:([A-Za-z0-9._-]+)@)?([A-Za-z0-9._-]+|\\[[0-9A-Fa-f:.]+\\])(?:#([1-9][0-9]{0,4}))?$")
(define ssh-methods '("ssh" "scp" "sftp" "rsync" "sshx" "-"))
;; The hops (each a list of method, user or #f, host, port or #f) and the local name of
;; NAME, or #f for a local name.
(define (remote-parts name)
  (and (string? name)
       (not (regexp-match? #rx"^/:" name))
       (let ([m (regexp-match #px"^/((?:[^/:|]+:[^/|]*?\\|)*[^/:|]+:[^/|]*?):(.*)$" name)])
         (and m
              (let* ([hops (for/list ([h (string-split (cadr m) "|")])
                             (regexp-match remote-hop-rx h))])
                (and (andmap values hops)
                     (<= 1 (length hops) 4)
                     (andmap (lambda (h) (member (cadr h) ssh-methods)) hops)
                     (list (map cdr hops) (caddr m))))))))
(define (hop->string h)
  (string-append (if (equal? (car h) "-") "ssh" (car h)) ":"
                 (if (cadr h) (string-append (cadr h) "@") "")
                 (string-downcase (caddr h))
                 (if (cadddr h) (string-append "#" (cadddr h)) "")))
;; (file-remote-p FILE [IDENTIFICATION CONNECTED]): nil for a local name; else the prefix,
;; or the part IDENTIFICATION names (method, user, host, localname, hop). It never
;; connects; with CONNECTED it is nil (this library does not know which hosts are up).
(define (file-remote-p file [identification #f] [connected #f])
  (define parts (remote-parts file))
  (cond
    [(not parts) '()]
    [(true? connected) '()]
    [else
     (define hops (car parts))
     (define last (list-ref hops (sub1 (length hops))))
     (define id (and (true? identification)
                     (if (symbol? identification) (symbol->string identification) identification)))
     (define (or-nil v) (or v '()))
     (cond
       [(not id) (string-append "/" (string-join (map hop->string hops) "|") ":")]
       [(equal? id "method") (car last)]
       [(equal? id "user") (or-nil (cadr last))]
       [(equal? id "host") (string-downcase (caddr last))]
       [(equal? id "localname") (cadr parts)]
       [(equal? id "hop")
        (if (> (length hops) 1)
            (string-append "/" (string-join (map hop->string (reverse (cdr (reverse hops)))) "|") "|")
            '())]
       [else '()])]))
;; (file-local-name FILE): the local name of a remote FILE, FILE itself if local.
(define (file-local-name file)
  (define parts (remote-parts file))
  (if parts (cadr parts) file))
(define (abbreviate-file-name name)
  (define h (directory-file-name (home)))
  (cond [(equal? name h) "~"]
        [(string-prefix? name (string-append h "/")) (string-append "~" (substring name (string-length h)))]
        [else name]))
