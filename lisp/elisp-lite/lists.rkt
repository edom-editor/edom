#lang racket/base
;; Primitives: conses, lists, vectors and generic sequences.
;;
;; Loops here walk pairs directly rather than calling Racket list functions on Elisp lists:
;; Elisp lists may be improper or mutated, and Racket caches `list?` results on pairs.

(require racket/list
         racket/vector
         "core.rkt")

(provide (protect-out seq->list el-length el-sort list->seq-like el-nreverse el-elt))

(define (el-car x) (cond [(pair? x) (car x)] [(null? x) '()] [else (wrong-type 'listp x)]))
(define (el-cdr x) (cond [(pair? x) (cdr x)] [(null? x) '()] [else (wrong-type 'listp x)]))

(defprims
  [cons cons]
  [car el-car]
  [cdr el-cdr]
  [list list]
  [vector vector])
(defprim (car-safe x) (if (pair? x) (car x) '()))
(defprim (cdr-safe x) (if (pair? x) (cdr x) '()))

;; c[ad]+r combinations up to four letters.
(for* ([n (in-range 2 5)]
       [ops (in-list (let loop ([n n])
                       (if (zero? n) '(()) (for*/list ([r (loop (sub1 n))] [o '(#\a #\d)]) (cons o r)))))])
  (define name (string->symbol (string-append "c" (list->string ops) "r")))
  (define fs (map (lambda (o) (if (char=? o #\a) el-car el-cdr)) (reverse ops)))
  (fset! name (lambda (x) (for/fold ([x x]) ([f (in-list fs)]) (f x)))))

(defprim (setcar p v) (unless (pair? p) (wrong-type 'consp p)) (setcar! p v) v)
(defprim (setcdr p v) (unless (pair? p) (wrong-type 'consp p)) (setcdr! p v) v)

(defprim (make-list n v) (for/list ([_ (in-range n)]) v))
(defprim (cl-list* a . rest)
  (let loop ([a a] [rest rest])
    (if (null? rest) a (cons a (loop (car rest) (cdr rest))))))

;; Walking a list that may be circular (manual, "Circular Objects"): `slow' moves one cell
;; for every two of the walk, so the walk meets it again only on a loop, which is an error.
(define-syntax-rule (advance-slow slow n l lst)
  (let ([slow* (if (odd? n) (cdr slow) slow)])
    (when (and (odd? n) (eq? slow* l)) (signal 'circular-list (list lst)))
    slow*))

(define (el-length x)
  (cond [(null? x) 0]
        [(pair? x)
         (let loop ([l x] [n 0] [slow x])
           (cond [(pair? l)
                  (let ([next (cdr l)])
                    (loop next (add1 n) (if (pair? next) (advance-slow slow n next x) slow)))]
                 [(null? l) n]
                 [else (wrong-type 'listp x)]))]
        [(string? x) (string-length x)]
        [(vector? x) (vector-length x)]
        [else (wrong-type 'sequencep x)]))
(defprims [length el-length])
(defprim (safe-length x)
  (let loop ([x x] [n 0]) (if (and (pair? x) (< n 10000000)) (loop (cdr x) (add1 n)) n)))
(defprim (proper-list-p x) (if (proper-list? x) (el-length x) '()))
;; For a list, only as many cells as the comparison needs are counted, so these work on a
;; circular list too.
(define (bounded-length s n)
  (if (pair? s)
      (let loop ([l s] [k 0])
        (if (and (pair? l) (<= k n)) (loop (cdr l) (add1 k)) k))
      (el-length s)))
(defprim (length= s n) (bool (= (bounded-length s n) n)))
(defprim (length< s n) (bool (< (bounded-length s n) n)))
(defprim (length> s n) (bool (> (bounded-length s n) n)))

(define (el-nthcdr n x)
  (unless (exact-integer? n) (wrong-type 'integerp n))
  (let loop ([n n] [x x])
    (cond [(<= n 0) x]
          [(pair? x) (loop (sub1 n) (cdr x))]
          [(null? x) '()]
          [else (wrong-type 'listp x)])))
(defprims [nthcdr el-nthcdr])
(defprim (nth n x) (el-car (el-nthcdr n x)))

(define (el-elt s n)
  (cond [(or (pair? s) (null? s))
         (define tail (el-nthcdr n s))
         (if (and (pair? tail) (>= n 0)) (car tail) (args-out-of-range s n))]
        [(vector? s) (if (and (exact-integer? n) (< -1 n (vector-length s)))
                         (vector-ref s n)
                         (args-out-of-range s n))]
        [(string? s) (if (and (exact-integer? n) (< -1 n (string-length s)))
                         (char->integer (string-ref s n))
                         (args-out-of-range s n))]
        [else (wrong-type 'sequencep s)]))
(defprims [elt el-elt])
(defprim (aref a i)
  (cond [(or (vector? a) (string? a)) (el-elt a i)]
        [(el-record? a) (el-elt (el-record-slots a) i)]
        [else (wrong-type 'arrayp a)]))
(define (el-aset a i v)
  (cond [(el-record? a) (el-aset (el-record-slots a) i v)]
        [(vector? a)
         (unless (and (exact-integer? i) (< -1 i (vector-length a))) (args-out-of-range a i))
         (vector-set! a i v)
         (claim-lambdas! v)]
        [(string? a)
         (unless (and (exact-integer? i) (< -1 i (string-length a))) (args-out-of-range a i))
         (when (immutable? a) (signal 'error (list "Attempt to modify a constant string")))
         (unless (exact-integer? v) (wrong-type 'characterp v))
         (string-set! a i (integer->char v))]
        [else (wrong-type 'arrayp a)])
  v)
(defprims [aset el-aset])
(defprim (edom--set-elt s n v)
  (if (pair? s)
      (let ([tail (el-nthcdr n s)])
        (unless (pair? tail) (args-out-of-range s n))
        (setcar! tail v)
        v)
      (el-aset s n v)))
(defprim (edom--set-nthcdr n lst v)
  (if (<= n 0)
      v
      (let ([tail (el-nthcdr (sub1 n) lst)])
        (unless (pair? tail) (args-out-of-range lst n))
        (setcdr! tail v)
        lst)))

(defprim (last x [n '()])
  (define k (if (null? n) 1 n))
  (let loop ([lead (el-nthcdr k x)] [x x])
    (if (pair? lead) (loop (cdr lead) (cdr x)) x)))

(define (el-butlast x [n '()])
  (define k (if (null? n) 1 n))
  (define len (el-length x))
  (if (<= k 0)
      x
      (let loop ([x x] [m (- len k)])
        (if (<= m 0) '() (cons (car x) (loop (cdr x) (sub1 m)))))))
(defprims [butlast el-butlast])
(defprim (nbutlast x [n '()])
  (define k (if (null? n) 1 n))
  (define len (el-length x))
  (cond [(<= k 0) x]
        [(<= len k) '()]
        [else (setcdr! (el-nthcdr (- len k 1) x) '()) x]))

(defprim (take n x)
  (let loop ([n n] [x x])
    (if (and (> n 0) (pair? x)) (cons (car x) (loop (sub1 n) (cdr x))) '())))
(defprim (ntake n x)
  (cond [(<= n 0) '()]
        [else (let ([tail (el-nthcdr (sub1 n) x)])
                (when (pair? tail) (setcdr! tail '()))
                x)]))

;; Any sequence as a fresh Racket list.
(define (seq->list s)
  (cond [(null? s) '()]
        [(pair? s) (list-copy* s)]
        [(vector? s) (vector->list s)]
        [(string? s) (for/list ([c (in-string s)]) (char->integer c))]
        [else (wrong-type 'sequencep s)]))

;; Build a sequence of the same type as `like` from a list.
(define (list->seq-like lst like)
  (cond [(vector? like) (list->vector lst)]
        [(string? like) (list->string (map integer->char lst))]
        [else lst]))

(defprim (reverse s)
  (cond [(or (pair? s) (null? s))
         (el-length s)
         (let loop ([s s] [acc '()])
           (cond [(pair? s) (loop (cdr s) (cons (car s) acc))]
                 [(null? s) acc]
                 [else (wrong-type 'listp s)]))]
        [else (list->seq-like (reverse (seq->list s)) s)]))

(define (el-nreverse s)
  (cond [(or (pair? s) (null? s))
         (let loop ([s s] [prev '()])
           (cond [(pair? s)
                  (let ([next (cdr s)])
                    (setcdr! s prev)
                    (loop next s))]
                 [(null? s) prev]
                 [else (wrong-type 'listp s)]))]
        [(vector? s)
         (define n (vector-length s))
         (for ([i (in-range (quotient n 2))])
           (define t (vector-ref s i))
           (vector-set! s i (vector-ref s (- n i 1)))
           (vector-set! s (- n i 1) t))
         s]
        [(string? s) (list->string (reverse (string->list s)))]
        [else (wrong-type 'sequencep s)]))
(defprims [nreverse el-nreverse])

(defprim (append . args)
  (cond
    [(null? args) '()]
    [else
     (let loop ([args args])
       (if (null? (cdr args))
           (car args)
           (let ([head (seq->list (car args))]
                 [rest (loop (cdr args))])
             (if (null? head) rest (append head rest)))))]))

(defprim (nconc . args)
  (let loop ([args args])
    (cond [(null? args) '()]
          [(null? (cdr args)) (car args)]
          [(null? (car args)) (loop (cdr args))]
          [(pair? (car args))
           (define rest (loop (cdr args)))
           (let ([l (car args)]) (unless (proper-list? l) (when (circular? l) (signal 'circular-list (list l)))))
           (let last-pair ([p (car args)])
             (if (pair? (cdr p)) (last-pair (cdr p)) (setcdr! p rest)))
           (car args)]
          [else (wrong-type 'consp (car args))])))

(defprim (vconcat . args) (list->vector (append* (map seq->list args))))
(defprim (make-vector n v) (make-vector n v))
(defprim (fillarray a v)
  (cond [(vector? a) (vector-fill! a v)]
        [(string? a) (string-fill! a (integer->char v))]
        [else (wrong-type 'arrayp a)])
  a)
(defprim (copy-sequence s)
  (cond [(null? s) '()]
        [(pair? s) (list-copy* s)]
        [(vector? s) (vector-copy s)]
        [(el-record? s) (el-record (vector-copy (el-record-slots s)))]
        [(string? s) ((unbox string-copier) s)]
        [else (wrong-type 'sequencep s)]))
(provide (protect-out string-copier))
;; Replaced by strings.rkt so text properties are copied too.
(define string-copier (box string-copy))

(define (copy-tree x [vec? #f])
  (cond [(pair? x)
         (let loop ([x x])
           (if (pair? x) (cons (copy-tree (car x) vec?) (loop (cdr x))) (copy-tree x vec?)))]
        [(and vec? (vector? x)) (vector-map (lambda (e) (copy-tree e vec?)) x)]
        [(and vec? (el-record? x)) (el-record (vector-map (lambda (e) (copy-tree e vec?)) (el-record-slots x)))]
        [else x]))
(defprim (copy-tree x [vec '()]) (copy-tree x (truthy? vec)))
(defprim (copy-alist a)
  (let loop ([a a])
    (cond [(pair? a) (cons (if (pair? (car a)) (cons (caar a) (cdar a)) (car a)) (loop (cdr a)))]
          [else '()])))
(defprim (cl-copy-list x) (if (pair? x) (let loop ([x x]) (if (pair? x) (cons (car x) (loop (cdr x))) x)) x))

;; Membership and association.
(define (mem same? x lst)
  (let loop ([l lst] [n 0] [slow lst])
    (cond [(pair? l)
           (if (same? x (car l))
               l
               (let ([next (cdr l)])
                 (loop next (add1 n) (if (pair? next) (advance-slow slow n next lst) slow))))]
          [(null? l) '()]
          [else (wrong-type 'listp lst)])))
(defprim (memq x l) (mem eq? x l))
(defprim (memql x l) (mem eqv? x l))
(defprim (member x l) (mem equal? x l))
(defprim (member-ignore-case x l)
  (mem (lambda (a b) (and (string? b) (string-ci=? a b))) x l))

(define (ass same? key alist)
  (let loop ([l alist] [n 0] [slow alist])
    (cond [(pair? l)
           (if (and (pair? (car l)) (same? key (caar l)))
               (car l)
               (let ([next (cdr l)])
                 (loop next (add1 n) (if (pair? next) (advance-slow slow n next alist) slow))))]
          [(null? l) '()]
          [else (wrong-type 'listp alist)])))
(defprim (assq k a) (ass eq? k a))
(defprim (assoc k a [test '()])
  (if (null? test)
      (ass equal? k a)
      (ass (lambda (x y) (truthy? (funcall test y x))) k a)))
(define (rass same? v alist)
  (let loop ([l alist] [n 0] [slow alist])
    (cond [(pair? l)
           (if (and (pair? (car l)) (same? v (cdar l)))
               (car l)
               (let ([next (cdr l)])
                 (loop next (add1 n) (if (pair? next) (advance-slow slow n next alist) slow))))]
          [(null? l) '()]
          [else (wrong-type 'listp alist)])))
(defprim (rassq v a) (rass eq? v a))
(defprim (rassoc v a) (rass equal? v a))
(defprim (assoc-default key alist [test '()] [default '()])
  (let loop ([l alist])
    (cond [(pair? l)
           (define el (car l))
           (define k (if (pair? el) (car el) el))
           (if (if (null? test) (equal? k key) (truthy? (funcall test k key)))
               (if (pair? el) (cdr el) default)
               (loop (cdr l)))]
          [else '()])))
(defprim (alist-get key alist [default '()] [remove '()] [test '()])
  (define p (if (null? test)
                (ass eq? key alist)
                (ass (lambda (x y) (truthy? (funcall test y x))) key alist)))
  (if (pair? p) (cdr p) default))
(defprim (edom--plist-set plist prop v pred)
  (define same? (if (null? pred) eq? (lambda (a b) (truthy? (funcall pred a b)))))
  (define p (plist-find plist prop same?))
  (cond [(pair? p) (setcar! (cdr p) v) plist]
        [else (list* prop v plist)]))
(defprim (edom--alist-set key alist v test remove)
  (define p (if (null? test)
                (ass eq? key alist)
                (ass (lambda (x y) (truthy? (funcall test x y))) key alist)))
  (cond [(pair? p) (setcdr! p v) alist]
        [else (cons (cons key v) alist)]))
;; Destructive, as the manual says ("Association Lists"): the matching conses are unlinked
;; and the list's head returned.
(define (alist-delete! same? alist)
  (let skip ([l alist])
    (cond [(and (pair? l) (pair? (car l)) (same? (caar l))) (skip (cdr l))]
          [(pair? l)
           (let loop ([prev l])
             (define next (cdr prev))
             (cond [(and (pair? next) (pair? (car next)) (same? (caar next)))
                    (setcdr! prev (cdr next)) (loop prev)]
                   [(pair? next) (loop next)]
                   [else (void)]))
           l]
          [else l])))
(defprim (assoc-delete-all key alist [test '()])
  (alist-delete! (if (null? test) (lambda (k) (equal? key k)) (lambda (k) (truthy? (funcall test k key))))
                 alist))
(defprim (assq-delete-all key alist) (alist-delete! (lambda (k) (eq? key k)) alist))
(defprim (rassq-delete-all value alist)
  (let skip ([l alist])
    (cond [(and (pair? l) (pair? (car l)) (eq? (cdar l) value)) (skip (cdr l))]
          [(pair? l)
           (let loop ([prev l])
             (define next (cdr prev))
             (cond [(and (pair? next) (pair? (car next)) (eq? (cdar next) value))
                    (setcdr! prev (cdr next)) (loop prev)]
                   [(pair? next) (loop next)]
                   [else (void)]))
           l]
          [else l])))

;; Destructive removal: unlink matching conses.
(define (del! same? x lst)
  (el-length lst)   ; a circular or dotted list is an error before anything is unlinked
  (let skip ([lst lst])
    (cond [(and (pair? lst) (same? x (car lst))) (skip (cdr lst))]
          [(pair? lst)
           (let loop ([prev lst])
             (define next (cdr prev))
             (cond [(pair? next)
                    (if (same? x (car next))
                        (begin (setcdr! prev (cdr next)) (loop prev))
                        (loop next))]
                   [else (void)]))
           lst]
          [else lst])))
(defprim (delq x l) (del! eq? x l))
(defprim (delete x s)
  (cond [(or (pair? s) (null? s)) (del! equal? x s)]
        [else (list->seq-like (filter (lambda (e) (not (equal? e x))) (seq->list s)) s)]))
(defprim (remq x l) (filter (lambda (e) (not (eq? e x))) (list-copy* l)))
(defprim (remove x s)
  (list->seq-like (filter (lambda (e) (not (equal? e x))) (seq->list s)) s))
(defprim (delete-dups l)
  (define seen (make-hash))
  (for/list ([x (in-list (list-copy* l))] #:unless (hash-ref seen x #f))
    (hash-set! seen x #t)
    x))
(defprim (delete-consecutive-dups l . _)
  (let loop ([l (list-copy* l)])
    (cond [(or (null? l) (null? (cdr l))) l]
          [(equal? (car l) (cadr l)) (loop (cdr l))]
          [else (cons (car l) (loop (cdr l)))])))

(defprim (number-sequence from [to '()] [inc '()])
  (cond
    [(or (null? to) (= from to)) (list from)]
    [else
     (define step (if (null? inc) 1 inc))
     (when (zero? step) (signal 'error (list "The step size must be nonzero")))
     (let loop ([i 0] [acc '()])
       (define x (+ from (* i step)))
       (if (if (> step 0) (<= x to) (>= x to))
           (loop (add1 i) (cons x acc))
           (reverse acc)))]))

;; Mapping.
(define (el-mapcar f s)
  (define p (resolve-function f))
  (cond [(or (pair? s) (null? s))
         (let loop ([s s])
           (cond [(pair? s) (let ([v (p (car s))]) (cons v (loop (cdr s))))]
                 [(null? s) '()]
                 [else (wrong-type 'listp s)]))]
        [else (for/list ([x (in-list (seq->list s))]) (p x))]))
(defprims [mapcar el-mapcar])
(defprim (mapc f s)
  (define p (resolve-function f))
  (cond [(or (pair? s) (null? s))
         (let loop ([l s]) (when (pair? l) (p (car l)) (loop (cdr l))))]
        [else (for ([x (in-list (seq->list s))]) (p x))])
  s)
(defprim (mapcan f s)
  (define parts (el-mapcar f s))
  (append* (map list-copy* parts)))
(defprim (cl-mapcar f . seqs)
  (define p (resolve-function f))
  (apply map p (let* ([ls (map seq->list seqs)]
                      [n (apply min (map length ls))])
                 (map (lambda (l) (take l n)) ls))))
(defprim (cl-mapc f . seqs)
  (define p (resolve-function f))
  (apply for-each p (let* ([ls (map seq->list seqs)]
                           [n (apply min (map length ls))])
                      (map (lambda (l) (take l n)) ls)))
  (car seqs))
(defprim (cl-mapcan f . seqs)
  (define p (resolve-function f))
  (append* (map list-copy*
                (apply map p (let* ([ls (map seq->list seqs)]
                                    [n (apply min (map length ls))])
                               (map (lambda (l) (take l n)) ls))))))
(defprim (mapcar* f . seqs) (apply (resolve-function 'cl-mapcar) f seqs))

;; Sorting is stable. For a list, the sorted elements are written back into the original
;; conses, so the argument itself ends up sorted (Emacs only promises the return value).
(define (el-sort seq pred)
  (define p (resolve-function pred))
  (define (less? a b) (truthy? (p a b)))
  (cond
    [(or (pair? seq) (null? seq))
     (define sorted (sort (list-copy* seq) less?))
     (let loop ([cell seq] [s sorted])
       (when (pair? cell)
         (setcar! cell (car s))
         (loop (cdr cell) (cdr s))))
     seq]
    [(vector? seq)
     (define sorted (sort (vector->list seq) less?))
     (for ([x (in-list sorted)] [i (in-naturals)]) (vector-set! seq i x))
     seq]
    [else (wrong-type 'sequencep seq)]))

(define (value< a b)
  (cond [(and (real? a) (real? b)) (< a b)]
        [(and (string? a) (string? b)) (string<? a b)]
        [(and (symbol? a) (symbol? b)) (string<? (symbol->string a) (symbol->string b))]
        [(and (pair? a) (pair? b))
         (cond [(value< (car a) (car b)) #t]
               [(value< (car b) (car a)) #f]
               [else (value< (cdr a) (cdr b))])]
        [(and (null? a) (pair? b)) #t]
        [else #f]))
(defprim (value< a b) (bool (value< a b)))

(defprim (sort seq . args)
  (cond
    [(and (pair? args) (null? (cdr args)) (not (keyword-symbol? (car args))))
     (el-sort seq (car args))]
    [else
     ;; (sort SEQ &key key lessp reverse in-place)
     (define key (plist-lookup args ':key '()))
     (define lessp (plist-lookup args ':lessp '()))
     (define rev? (truthy? (plist-lookup args ':reverse '())))
     (define in-place? (truthy? (plist-lookup args ':in-place '())))
     (define (k x) (if (null? key) x (funcall key x)))
     (define (less? a b)
       (let ([a (k a)] [b (k b)])
         (if (null? lessp) (value< a b) (truthy? (funcall lessp a b)))))
     (define sorted
       (let ([s (sort (seq->list seq) (if rev? (lambda (a b) (less? b a)) less?))])
         s))
     (cond [in-place?
            (cond [(pair? seq)
                   (let loop ([cell seq] [s sorted])
                     (when (pair? cell) (setcar! cell (car s)) (loop (cdr cell) (cdr s))))
                   seq]
                  [(vector? seq)
                   (for ([x (in-list sorted)] [i (in-naturals)]) (vector-set! seq i x))
                   seq]
                  [else seq])]
           [else (list->seq-like sorted seq)])]))

;; Property lists. `plist-get' never signals; the others signal on a circular list
;; (`circular?' first, so the walk itself stays simple).
(define (circular? l)
  (let loop ([slow l] [fast l])
    (and (pair? fast) (pair? (cdr fast))
         (let ([slow (cdr slow)] [fast (cddr fast)])
           (or (eq? slow fast) (loop slow fast))))))
(define (plist-find plist prop pred [check? #t])
  (let loop ([p plist] [n 0] [slow plist])
    (cond [(and (pair? p) (pair? (cdr p)))
           (cond [(pred (car p) prop) p]
                 [else
                  (define next (cddr p))
                  (cond [(and (pair? next) (odd? n) (eq? (cddr slow) next))
                         (if check? (signal 'circular-list (list plist)) #f)]
                        [else (loop next (add1 n) (if (odd? n) (cddr slow) slow))])])]
          [else #f])))
(define (plist-pred args)
  (if (and (pair? args) (truthy? (car args)))
      (let ([f (car args)]) (lambda (a b) (truthy? (funcall f a b))))
      eq?))
(defprim (plist-get plist prop . pred)
  (define p (plist-find plist prop (plist-pred pred) #f))
  (if p (cadr p) '()))
(defprim (plist-member plist prop . pred)
  (or (plist-find plist prop (plist-pred pred)) '()))
(defprim (plist-put plist prop val . pred)
  (define p (plist-find plist prop (plist-pred pred)))
  (cond [p (setcar! (cdr p) val) plist]
        [(null? plist) (list prop val)]
        [else
         (let last ([l plist])
           (if (and (pair? (cdr l)) (pair? (cddr l)))
               (last (cddr l))
               (setcdr! (if (pair? (cdr l)) (cdr l) l) (list prop val))))
         plist]))
(defprim (lax-plist-get plist prop)
  (define p (plist-find plist prop equal?))
  (if p (cadr p) '()))
(defprim (cl-getf plist prop [default '()])
  (define p (plist-find plist prop eq?))
  (if p (cadr p) default))

(defprim (flatten-tree tree)
  (let loop ([t tree] [acc '()])
    (cond [(null? t) acc]
          [(pair? t) (loop (car t) (loop (cdr t) acc))]
          [else (cons t acc)])))
(defprim (ensure-list x) (if (or (pair? x) (null? x)) x (list x)))

(defprim (add-to-list sym element [append? '()] [compare '()])
  (define cur (el-symbol-value sym))
  (define same? (if (null? compare) equal? (lambda (a b) (truthy? (funcall compare a b)))))
  (cond [(pair? (mem (lambda (a b) (same? a b)) element cur)) cur]
        [else
         (el-set sym (if (truthy? append?)
                         (append (list-copy* cur) (list element))
                         (cons element cur)))]))

;; ---------------------------------------------------------------------------------------------
;; cl-lib and seq.el sequence functions. Keyword arguments :test, :key, :test-not, :start, :end,
;; :from-end, :initial-value and :count are honoured where they make sense.

(define (kw args k [default '()]) (plist-lookup args k default))

(define (make-test args)
  (define test (kw args ':test))
  (define test-not (kw args ':test-not))
  (define key (kw args ':key))
  (define base
    (cond [(not (null? test)) (lambda (a b) (truthy? (funcall test a b)))]
          [(not (null? test-not)) (lambda (a b) (not (truthy? (funcall test-not a b))))]
          [else eqv?]))
  (values base (if (null? key) (lambda (x) x) (lambda (x) (funcall key x)))))

(define (key-fn args)
  (define key (kw args ':key))
  (if (null? key) (lambda (x) x) (lambda (x) (funcall key x))))

(define (pred-fn f) (let ([p (resolve-function f)]) (lambda (x) (truthy? (p x)))))

(define (slice lst args)
  (define start (kw args ':start 0))
  (define end (kw args ':end))
  (define n (length lst))
  (values (take lst (min n start))
          (drop (take lst (if (null? end) n (min n end))) (min n start))
          (if (null? end) '() (drop lst (min n end)))))

(defprim (cl-member x l . args)
  (define-values (same? k) (make-test args))
  (mem (lambda (a b) (same? a (k b))) x l))
(defprim (cl-member-if f l . args)
  (define p (pred-fn f)) (define k (key-fn args))
  (let loop ([l l]) (cond [(pair? l) (if (p (k (car l))) l (loop (cdr l)))] [else '()])))
(defprim (cl-assoc x a . args)
  (define-values (same? k) (make-test args))
  (ass (lambda (a b) (same? a (k b))) x a))
(defprim (cl-rassoc x a . args)
  (define-values (same? k) (make-test args))
  (rass (lambda (a b) (same? a (k b))) x a))
(defprim (cl-some f s . more)
  (define p (resolve-function f))
  (define ls (map seq->list (cons s more)))
  (define n (apply min (map length ls)))
  (or (for/or ([i (in-range n)])
        (define v (apply p (map (lambda (l) (list-ref l i)) ls)))
        (and (truthy? v) v))
      '()))
(defprim (cl-every f s . more)
  (define p (resolve-function f))
  (define ls (map seq->list (cons s more)))
  (define n (apply min (map length ls)))
  (let loop ([i 0] [last 't])
    (if (= i n)
        last
        (let ([v (apply p (map (lambda (l) (list-ref l i)) ls))])
          (if (truthy? v) (loop (add1 i) v) '())))))
(defprim (cl-notany f s) (bool (not (ormap (pred-fn f) (seq->list s)))))
(defprim (cl-notevery f s) (bool (not (andmap (pred-fn f) (seq->list s)))))
(defprim (cl-reduce f s . args)
  (define p (resolve-function f))
  (define k (key-fn args))
  (define-values (_before mid _after) (slice (seq->list s) args))
  (define items (map k mid))
  (define init-given? (plist-find args ':initial-value eq?))
  (define from-end? (truthy? (kw args ':from-end)))
  (define ordered (if from-end? (reverse items) items))
  (define (step acc x) (if from-end? (p x acc) (p acc x)))
  (cond [init-given? (for/fold ([acc (cadr init-given?)]) ([x (in-list ordered)]) (step acc x))]
        [(null? ordered) (p)]
        [else (for/fold ([acc (car ordered)]) ([x (in-list (cdr ordered))]) (step acc x))]))
(defprim (cl-subseq s start [end '()])
  (define l (seq->list s))
  (define n (length l))
  (define a (if (< start 0) (+ n start) start))
  (define b (cond [(null? end) n] [(< end 0) (+ n end)] [else end]))
  (unless (<= 0 a b n) (args-out-of-range s start end))
  (list->seq-like (take (drop l a) (- b a)) s))
(fset! 'seq-subseq (cell-function (sym-cell 'cl-subseq)))
(defprim (cl-sort s pred . args)
  (define k (key-fn args))
  (define p (resolve-function pred))
  (el-sort s (lambda (a b) (p (k a) (k b)))))
(fset! 'cl-stable-sort (cell-function (sym-cell 'cl-sort)))
(define (dedupe l same? k)
  (let loop ([l l] [acc '()])
    (cond [(null? l) (reverse acc)]
          [(ormap (lambda (y) (same? (k (car l)) (k y))) (cdr l)) (loop (cdr l) acc)]
          [else (loop (cdr l) (cons (car l) acc))])))
(defprim (cl-adjoin x l . args)
  (define-values (same? k) (make-test args))
  (if (pair? (mem (lambda (a b) (same? (k a) (k b))) x l)) l (cons x l)))
(defprim (cl-intersection a b . args)
  ;; As cl-lib computes it: the elements of the shorter list found in the longer, in
  ;; reverse order (the manual leaves the order unspecified).
  (define-values (same? k) (make-test args))
  (define-values (long short) (if (>= (el-length a) (el-length b)) (values a b) (values b a)))
  (define ll (list-copy* long))
  (if (and (null? args) (equal? a b))
      a
      (reverse (filter (lambda (x) (ormap (lambda (y) (same? (k x) (k y))) ll)) (list-copy* short)))))
(defprim (cl-set-difference a b . args)
  (define-values (same? k) (make-test args))
  (define lb (list-copy* b))
  (filter (lambda (x) (not (ormap (lambda (y) (same? (k x) (k y))) lb))) (list-copy* a)))
(defprim (cl-subsetp a b . args)
  (define-values (same? k) (make-test args))
  (define lb (list-copy* b))
  (bool (andmap (lambda (x) (ormap (lambda (y) (same? (k x) (k y))) lb)) (list-copy* a))))
(defprim (cl-list-length l) (if (proper-list? l) (el-length l) '()))
(defprim (cl-tailp sub l)
  (let loop ([l l]) (cond [(eqv? l sub) 't] [(pair? l) (loop (cdr l))] [else '()])))
(defprim (cl-ldiff l sub)
  (let loop ([l l]) (if (or (eq? l sub) (not (pair? l))) '() (cons (car l) (loop (cdr l))))))
(defprim (cl-fill s v . _) (cond [(vector? s) (vector-fill! s v) s]
                                 [else (let loop ([l s]) (when (pair? l) (setcar! l v) (loop (cdr l)))) s]))
(defprim (cl-concatenate type . seqs)
  (define all (append* (map seq->list seqs)))
  (case type
    [(vector) (list->vector all)]
    [(string) (list->string (map integer->char all))]
    [else all]))
(defprim (cl-coerce x type)
  (case type
    [(list) (seq->list x)]
    [(vector) (if (vector? x) x (list->vector (seq->list x)))]
    [(string) (if (string? x) x (list->string (map integer->char (seq->list x))))]
    [(float) (exact->inexact x)]
    [(character) (if (string? x) (char->integer (string-ref x 0)) x)]
    [else x]))

(for ([name (in-list '(cl-first cl-second cl-third cl-fourth cl-fifth cl-sixth cl-seventh cl-eighth
                                cl-ninth cl-tenth))]
      [i (in-naturals)])
  (fset! name (lambda (l) (el-car (el-nthcdr i l)))))
(fset! 'cl-rest el-cdr)
(defprim (cl-endp x) (bool (null? x)))
(defprim (cl-values . xs) xs)
(defprim (cl-values-list xs) xs)
(defprim (cl-acons k v a) (cons (cons k v) a))
(defprim (cl-pairlis ks vs [a '()]) (append (map cons (list-copy* ks) (list-copy* vs)) a))

;; seq.el basics.
(defprim (seq-elt s n) (el-elt s n))
(defprim (seq-length s) (el-length s))
(defprim (seq-empty-p s) (bool (zero? (el-length s))))
(defprim (seq-first s) (el-elt s 0))
(defprim (seq-rest s) (list->seq-like (let ([l (seq->list s)]) (if (null? l) l (cdr l))) s))
(defprim (seq-map f s) (el-mapcar f s))
(defprim (seq-do f s) (for-each (resolve-function f) (seq->list s)) s)
(defprim (seq-filter f s) (filter (pred-fn f) (seq->list s)))
(defprim (seq-remove f s) (filter (lambda (x) (not ((pred-fn f) x))) (seq->list s)))
(defprim (seq-reduce f s init)
  (define p (resolve-function f))
  (for/fold ([acc init]) ([x (in-list (seq->list s))]) (p acc x)))
(defprim (seq-find f s [default '()])
  (define p (pred-fn f))
  (let loop ([l (seq->list s)]) (cond [(null? l) default] [(p (car l)) (car l)] [else (loop (cdr l))])))
(defprim (seq-some f s)
  (define p (resolve-function f))
  (or (for/or ([x (in-list (seq->list s))]) (let ([v (p x)]) (and (truthy? v) v))) '()))
(defprim (seq-every-p f s) (bool (andmap (pred-fn f) (seq->list s))))
(defprim (seq-count f s) (length (filter (pred-fn f) (seq->list s))))
(defprim (seq-contains-p s x [test '()])
  (define same? (if (null? test) equal? (lambda (a b) (truthy? (funcall test a b)))))
  (bool (ormap (lambda (e) (same? x e)) (seq->list s))))
(defprim (seq-position s x [test '()])
  (define same? (if (null? test) equal? (lambda (a b) (truthy? (funcall test a b)))))
  (or (for/first ([e (in-list (seq->list s))] [i (in-naturals)] #:when (same? x e)) i) '()))
(defprim (seq-uniq s [test '()])
  (define same? (if (null? test) equal? (lambda (a b) (truthy? (funcall test a b)))))
  (let loop ([l (seq->list s)] [acc '()])
    (cond [(null? l) (reverse acc)]
          [(ormap (lambda (y) (same? (car l) y)) acc) (loop (cdr l) acc)]
          [else (loop (cdr l) (cons (car l) acc))])))
(defprim (seq-take s n) (list->seq-like (let ([l (seq->list s)]) (take l (max 0 (min n (length l))))) s))
(defprim (seq-drop s n) (list->seq-like (let ([l (seq->list s)]) (drop l (max 0 (min n (length l))))) s))
(defprim (seq-reverse s) (list->seq-like (reverse (seq->list s)) s))
(defprim (seq-concatenate type . seqs)
  (define all (append* (map seq->list seqs)))
  (case type
    [(vector) (list->vector all)]
    [(string) (list->string (map integer->char all))]
    [else all]))
(defprim (seq-into s type)
  (case type
    [(vector) (if (vector? s) s (list->vector (seq->list s)))]
    [(string) (if (string? s) s (list->string (map integer->char (seq->list s))))]
    [(list) (if (or (pair? s) (null? s)) s (seq->list s))]
    [else (signal 'error (list (format "Not a sequence type name: ~a" type)))]))
(defprim (seq-sort pred s) (list->seq-like (sort (seq->list s) (let ([p (resolve-function pred)]) (lambda (a b) (truthy? (p a b))))) s))
(defprim (seq-max s) (apply max (seq->list s)))
(defprim (seq-min s) (apply min (seq->list s)))
(defprim (seqp s) (bool (or (vector? s) (string? s) (pair? s) (null? s))))

;; ---------------------------------------------------------------------------------------------
;; The cl-seq functions that take :start and :end (cl-lib manual, "Sequence Functions"), on one
;; scheme: the elements in [start, end) are tested with the item test the keywords make
;; (:test, :test-not, :key, and :if/:if-not, which cl-remove and friends also accept).

(define (item-test x args)
  (define key (key-fn args))
  (define if-f (kw args ':if))
  (define if-not-f (kw args ':if-not))
  (cond [(not (null? if-f)) (let ([p (pred-fn if-f)]) (lambda (e) (p (key e))))]
        [(not (null? if-not-f)) (let ([p (pred-fn if-not-f)]) (lambda (e) (not (p (key e)))))]
        [else (define-values (same? k) (make-test args)) (lambda (e) (same? x (k e)))]))

(define (window args n [start-key ':start] [end-key ':end])
  (define start (kw args start-key 0))
  (define end (let ([e (kw args end-key)]) (if (null? e) n e)))
  (unless (and (exact-integer? start) (exact-integer? end) (<= 0 start end n))
    (signal 'args-out-of-range (list start end)))
  (values start end))

;; The indices in the window whose element passes, in order (last first with :from-end),
;; at most :count of them.
(define (hits vec test args)
  (define-values (start end) (window args (vector-length vec)))
  (define count (kw args ':count))
  (define from-end? (truthy? (kw args ':from-end)))
  (define all (for/list ([i (if from-end? (in-range (sub1 end) (sub1 start) -1) (in-range start end))]
                         #:when (test (vector-ref vec i)))
                i))
  (if (and (exact-integer? count)) (take all (max 0 (min count (length all)))) all))

(define (seq->vector s) (if (vector? s) s (list->vector (seq->list s))))

(define (remove-hits s test args)
  (define vec (seq->vector s))
  (define gone (for/hasheqv ([i (in-list (hits vec test args))]) (values i #t)))
  (if (zero? (hash-count gone))
      s
      (list->seq-like (for/list ([e (in-vector vec)] [i (in-naturals)] #:unless (hash-ref gone i #f)) e) s)))

(defprim (cl-remove x s . args) (remove-hits s (item-test x args) args))
(defprim (cl-delete x s . args) (remove-hits s (item-test x args) args))
(defprim (cl-remove-if f s . args) (remove-hits s (item-test '() (list* ':if f args)) args))
(defprim (cl-remove-if-not f s . args) (remove-hits s (item-test '() (list* ':if-not f args)) args))
(fset! 'cl-delete-if (cell-function (sym-cell 'cl-remove-if)))
(fset! 'cl-delete-if-not (cell-function (sym-cell 'cl-remove-if-not)))

(define (position-of s test args)
  (define h (hits (seq->vector s) test (list* ':count 1 args)))
  (if (null? h) '() (car h)))
(defprim (cl-position x s . args) (position-of s (item-test x args) args))
(defprim (cl-position-if f s . args) (position-of s (item-test '() (list* ':if f args)) args))
(defprim (cl-position-if-not f s . args) (position-of s (item-test '() (list* ':if-not f args)) args))

(define (find-of s test args)
  (define i (position-of s test args))
  (if (null? i) '() (el-elt s i)))
(defprim (cl-find x s . args) (find-of s (item-test x args) args))
(defprim (cl-find-if f s . args) (find-of s (item-test '() (list* ':if f args)) args))
(defprim (cl-find-if-not f s . args) (find-of s (item-test '() (list* ':if-not f args)) args))

(define (count-of s test args) (length (hits (seq->vector s) test (list* ':count '() args))))
(defprim (cl-count x s . args) (count-of s (item-test x args) args))
(defprim (cl-count-if f s . args) (count-of s (item-test '() (list* ':if f args)) args))
(defprim (cl-count-if-not f s . args) (count-of s (item-test '() (list* ':if-not f args)) args))

(define (substitute-of new s test args)
  (define vec (vector-copy (seq->vector s)))
  (for ([i (in-list (hits vec test args))]) (vector-set! vec i new))
  (list->seq-like (vector->list vec) s))
(defprim (cl-substitute new old s . args) (substitute-of new s (item-test old args) args))
(defprim (cl-substitute-if new f s . args) (substitute-of new s (item-test '() (list* ':if f args)) args))
(defprim (cl-substitute-if-not new f s . args)
  (substitute-of new s (item-test '() (list* ':if-not f args)) args))
(fset! 'cl-nsubstitute (cell-function (sym-cell 'cl-substitute)))
(fset! 'cl-nsubstitute-if (cell-function (sym-cell 'cl-substitute-if)))
(fset! 'cl-nsubstitute-if-not (cell-function (sym-cell 'cl-substitute-if-not)))

;; An element in the window is a duplicate if a later one in it is the same (an earlier one,
;; with :from-end).
(define (dedupe-of s args)
  (define vec (seq->vector s))
  (define-values (start end) (window args (vector-length vec)))
  (define-values (same? k) (make-test args))
  (define from-end? (truthy? (kw args ':from-end)))
  (define gone
    (for/hasheqv ([i (in-range start end)]
                  #:when (for/or ([j (if from-end? (in-range start i) (in-range (add1 i) end))])
                           (same? (k (vector-ref vec i)) (k (vector-ref vec j)))))
      (values i #t)))
  (if (zero? (hash-count gone))
      s
      (list->seq-like (for/list ([e (in-vector vec)] [i (in-naturals)] #:unless (hash-ref gone i #f)) e) s)))
(defprim (cl-remove-duplicates s . args) (dedupe-of s args))
(defprim (cl-delete-duplicates s . args) (dedupe-of s args))

;; The first index in SEQ1's window where the two differ, or nil (the last such, plus one,
;; with :from-end).
(defprim (cl-mismatch s1 s2 . args)
  (define v1 (seq->vector s1))
  (define v2 (seq->vector s2))
  (define-values (a1 b1) (window args (vector-length v1) ':start1 ':end1))
  (define-values (a2 b2) (window args (vector-length v2) ':start2 ':end2))
  (define-values (same? k) (make-test args))
  (define (eq-at i j) (same? (k (vector-ref v1 i)) (k (vector-ref v2 j))))
  (cond
    [(truthy? (kw args ':from-end))
     (let loop ([i b1] [j b2])
       (cond [(and (> i a1) (> j a2) (eq-at (sub1 i) (sub1 j))) (loop (sub1 i) (sub1 j))]
             [(and (= i a1) (= j a2)) '()]
             [else (sub1 i)]))]
    [else
     (let loop ([i a1] [j a2])
       (cond [(and (< i b1) (< j b2) (eq-at i j)) (loop (add1 i) (add1 j))]
             [(and (= i b1) (= j b2)) '()]
             [else i]))]))

;; Where SEQ1's window occurs in SEQ2's, or nil.
(defprim (cl-search s1 s2 . args)
  (define v1 (seq->vector s1))
  (define v2 (seq->vector s2))
  (define-values (a1 b1) (window args (vector-length v1) ':start1 ':end1))
  (define-values (a2 b2) (window args (vector-length v2) ':start2 ':end2))
  (define-values (same? k) (make-test args))
  (define len (- b1 a1))
  (define (at? j) (for/and ([i (in-range len)])
                    (same? (k (vector-ref v1 (+ a1 i))) (k (vector-ref v2 (+ j i))))))
  (define starts (in-range a2 (add1 (- b2 len))))
  (or (if (truthy? (kw args ':from-end))
          (for/last ([j starts] #:when (at? j)) j)
          (for/first ([j starts] #:when (at? j)) j))
      '()))

;; cl-union as the cl-lib manual's note says: the elements of the shorter list missing from
;; the longer, then the longer list.
(defprim (cl-union a b . args)
  (cond
    [(null? a) b]
    [(null? b) a]
    [(and (null? args) (equal? a b)) a]
    [else
     (define-values (long short) (if (>= (el-length a) (el-length b)) (values a b) (values b a)))
     (define-values (same? k) (make-test args))
     (define ll (list-copy* long))
     (append (reverse (filter (lambda (y) (not (ormap (lambda (x) (same? (k y) (k x))) ll)))
                              (list-copy* short)))
             long)]))
