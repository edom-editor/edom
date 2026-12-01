#lang racket/base
;; Macros implemented in Racket: backquote, generalized places (setf and friends), pcase and
;; cl-case. Simpler macros are written in Elisp in prelude.el.
;;
;; Expanders receive and return Elisp data. Note that nil is '() here, never the symbol `nil`.

(require racket/list
         racket/match
         "core.rkt"
         "read.rkt"
         "compile.rkt")

(provide (protect-out define-macro
         gensym*
         place-parts
         self-quoting?))

(define-syntax-rule (define-macro (name . args) body ...)
  (fset! 'name (cons 'macro (lambda args body ...))))

(define gensym-counter 0)
(define (gensym* [prefix "g"])
  (set! gensym-counter (add1 gensym-counter))
  (string->uninterned-symbol (format "~a~a" prefix gensym-counter)))

(define (self-quoting? x)
  (or (null? x) (eq? x 't) (number? x) (string? x) (keyword-symbol? x)))

(define (quoted x) (if (self-quoting? x) x (list 'quote x)))

;; ---------------------------------------------------------------------------------------------
;; Backquote

(define (const-form? f)
  (or (self-quoting? f)
      (and (pair? f) (eq? (car f) 'quote))))

(define (unquote-form? x sym)
  (and (pair? x) (eq? (car x) sym) (pair? (cdr x)) (null? (cddr x))))

(define (bq-expand x depth)
  (cond
    [(vector? x)
     (define inner (bq-expand (vector->list x) depth))
     (if (const-form? inner) (list 'quote x) (list 'vconcat inner))]
    [(not (pair? x)) (quoted x)]
    [(unquote-form? x unquote-symbol)
     (if (zero? depth)
         (cadr x)
         (list 'list (list 'quote unquote-symbol) (bq-expand (cadr x) (sub1 depth))))]
    [(unquote-form? x bq-symbol)
     (list 'list (list 'quote bq-symbol) (bq-expand (cadr x) (add1 depth)))]
    [else
     ;; Walk the elements. `segments` collects (item . form) and (splice . form) in reverse.
     (let loop ([x x] [segments '()])
       (cond
         [(or (not (pair? x)) (unquote-form? x unquote-symbol))
          (bq-build (reverse segments) (if (null? x) #f (bq-expand x depth)) )]
         [(and (unquote-form? x splice-symbol) (zero? depth))
          ;; `(a . ,@b)` is the same as `(a . ,b)`.
          (bq-build (reverse segments) (cadr x))]
         [else
          (define el (car x))
          (cond
            [(unquote-form? el splice-symbol)
             (if (zero? depth)
                 (loop (cdr x) (cons (cons 'splice (cadr el)) segments))
                 (loop (cdr x)
                       (cons (cons 'item
                                   (list 'list (list 'quote splice-symbol)
                                         (bq-expand (cadr el) (sub1 depth))))
                             segments)))]
            [else (loop (cdr x) (cons (cons 'item (bq-expand el depth)) segments))])]))]))

(define (unquoted f) (if (and (pair? f) (eq? (car f) 'quote)) (cadr f) f))

(define (bq-build segments tail)
  (cond
    [(and (andmap (lambda (s) (and (eq? (car s) 'item) (const-form? (cdr s)))) segments)
          (or (not tail) (const-form? tail)))
     (list 'quote
           (let loop ([s segments])
             (if (null? s)
                 (if tail (unquoted tail) '())
                 (cons (unquoted (cdar s)) (loop (cdr s))))))]
    [else
     ;; Group runs of items into (list ...) forms.
     (define groups
       (let loop ([s segments] [run '()])
         (define (flush) (if (null? run) '() (list (cons 'list (reverse run)))))
         (cond [(null? s) (flush)]
               [(eq? (caar s) 'item) (loop (cdr s) (cons (cdar s) run))]
               [else (append (flush) (list (cdar s)) (loop (cdr s) '()))])))
     (cond
       [(and (not tail) (= (length groups) 1) (pair? (car groups)) (eq? (caar groups) 'list)
             (andmap (lambda (s) (eq? (car s) 'item)) segments))
        (car groups)]
       [(and tail (andmap (lambda (s) (eq? (car s) 'item)) segments))
        (let loop ([s segments])
          (if (null? s) tail (list 'cons (cdar s) (loop (cdr s)))))]
       [else (cons 'append (append groups (list (or tail '()))))])]))

(fset! bq-symbol (cons 'macro (lambda (x) (bq-expand x 0))))
(fset! 'backquote (cons 'macro (lambda (x) (bq-expand x 0))))

;; ---------------------------------------------------------------------------------------------
;; Generalized places

;; Setter expanders: head symbol -> (lambda (value-form arg-forms) form).
(define setters (make-hasheq))
(define-syntax-rule (define-setter (name v . args) body)
  (hash-set! setters 'name (lambda (v arg-list) (apply (lambda args body) arg-list))))

(define-setter (car v x) `(setcar ,x ,v))
(define-setter (cdr v x) `(setcdr ,x ,v))
(define-setter (caar v x) `(setcar (car ,x) ,v))
(define-setter (cadr v x) `(setcar (cdr ,x) ,v))
(define-setter (cdar v x) `(setcdr (car ,x) ,v))
(define-setter (cddr v x) `(setcdr (cdr ,x) ,v))
(define-setter (car-safe v x) `(setcar ,x ,v))
(define-setter (cdr-safe v x) `(setcdr ,x ,v))
(define-setter (cl-first v x) `(setcar ,x ,v))
(define-setter (cl-rest v x) `(setcdr ,x ,v))
(define-setter (cl-second v x) `(setcar (cdr ,x) ,v))
(define-setter (cl-third v x) `(setcar (nthcdr 2 ,x) ,v))
(define-setter (nth v n x) `(setcar (nthcdr ,n ,x) ,v))
(define-setter (elt v seq n) `(edom--set-elt ,seq ,n ,v))
(define-setter (aref v a i) `(aset ,a ,i ,v))
(define-setter (get v s p) `(put ,s ,p ,v))
(define-setter (symbol-value v s) `(set ,s ,v))
(define-setter (symbol-function v s) `(fset ,s ,v))
(define-setter (default-value v s) `(set-default ,s ,v))
(define-setter (point v) `(goto-char ,v))
(define-setter (match-data v) `(set-match-data ,v))
(hash-set! setters 'gethash (lambda (v args) `(puthash ,(car args) ,v ,(cadr args))))

;; Places whose setter rebuilds the container and stores it back in an inner place:
;; head -> (values inner-place-index (lambda (value-form arg-forms) new-container-form)).
(define (rebuilder head)
  (case head
;; A key not in the plist goes at its front (manual, "Plist Access"; cl-lib's cl-getf).
    [(plist-get)
     (values 0 (lambda (v args)
                 `(edom--plist-set ,(car args) ,(cadr args) ,v
                                   ,(if (>= (length args) 3) (caddr args) '()))))]
    [(cl-getf)
     (values 0 (lambda (v args) `(edom--plist-set ,(car args) ,(cadr args) ,v ())))]
    [(map-elt)
     (values 0 (lambda (v args)
                 `(edom--map-set ,(car args) ,(cadr args) ,v
                                 ,(if (>= (length args) 4) (list-ref args 3) '()))))]
    [(alist-get)
     (values 1 (lambda (v args)
                 `(edom--alist-set ,(car args) ,(cadr args) ,v
                                    ,(if (>= (length args) 4) (list-ref args 3) '())
                                    ,(if (>= (length args) 5) (list-ref args 4) '()))))]
    [(nthcdr) (values 1 (lambda (v args) `(edom--set-nthcdr ,(car args) ,(cadr args) ,v)))]
    [(substring) (values 0 (lambda (v args) `(edom--set-substring ,v ,@args)))]
    [else (values #f #f)]))

(define (simple-form? f) (or (symbol? f) (const-form? f)))

;; Analyse a place. Returns (values bindings getter setter) where `bindings` is a let* binding
;; list evaluating the place's subforms once, `getter` reads the place and (setter value-form)
;; builds the form that stores into it and returns the stored value.
(define (place-parts place)
  (cond
    [(symbol? place)
     (values '() place (lambda (v) `(setq ,place ,v)))]
    [(not (pair? place)) (signal 'error (list (format "Invalid place: ~s" place)))]
    [else
     (define head (car place))
     (define args (list-copy* (cdr place)))
     (define-values (inner-index rebuild) (rebuilder head))
     (cond
       [inner-index
        (define-values (inner-bindings inner-get inner-set) (place-parts (list-ref args inner-index)))
        (define temps (for/list ([a (in-list args)] [i (in-naturals)])
                        (cond [(= i inner-index) inner-get]
                              [(simple-form? a) a]
                              [else (gensym* "a")])))
        (define bindings
          (append inner-bindings
                  (for/list ([a (in-list args)] [t (in-list temps)] [i (in-naturals)]
                             #:unless (or (= i inner-index) (simple-form? a)))
                    (list t a))))
        (values bindings
                (cons head temps)
                (lambda (v)
                  (define tmp (gensym* "v"))
                  `(let ((,tmp ,v))
                     ,(inner-set (rebuild tmp temps))
                     ,tmp)))]
       [(hash-ref setters head #f)
        => (lambda (set)
             (define temps (map (lambda (a) (if (simple-form? a) a (gensym* "a"))) args))
             (define bindings
               (for/list ([a (in-list args)] [t (in-list temps)] #:unless (simple-form? a))
                 (list t a)))
             (values bindings (cons head temps) (lambda (v) (set v temps))))]
       [else
        (define f (and (symbol? head) (or (function-cell-macro head) (cell-function (sym-cell head)))))
        (cond
          [(macro-object? f)
           (define-values (new changed?) (el-macroexpand-1 place))
           (place-parts new)]
          [(and (symbol? f) (not (null? f))) (place-parts (cons f (cdr place)))]
          ;; A function with a compiler macro (manual, "Declare Form"): the place is what
          ;; the compiler macro rewrites the call to, when that is a different form.
          [(and (symbol? head)
                (let ([cm (el-get head 'compiler-macro)])
                  (and (not (null? cm))
                       (let ([new (apply funcall cm place args)])
                         (and (not (eq? new place)) new)))))
           => place-parts]
          [else (signal 'error (list (format "Unknown place: ~s" place)))])])]))

(define (with-bindings bindings body)
  (if (null? bindings) body `(let* ,bindings ,body)))

(define (expand-setf place value)
  (define-values (bindings getter setter) (place-parts place))
  (with-bindings bindings (setter value)))

(define-macro (setf . pairs)
  (let loop ([ps pairs] [acc '()])
    (cond
      [(null? ps) (if (and (pair? acc) (null? (cdr acc))) (car acc) (cons 'progn (reverse acc)))]
      [(null? (cdr ps)) (signal 'wrong-number-of-arguments (list 'setf (length pairs)))]
      [else (loop (cddr ps) (cons (expand-setf (car ps) (cadr ps)) acc))])))

(define-macro (push value place)
  (cond
    [(symbol? place) `(setq ,place (cons ,value ,place))]
    [else
     (define-values (bindings getter setter) (place-parts place))
     (define v (gensym* "v"))
     `(let* ((,v ,value) ,@bindings) ,(setter `(cons ,v ,getter)))]))

(define-macro (pop place)
  (cond
    [(symbol? place) `(car-safe (prog1 ,place (setq ,place (cdr ,place))))]
    [else
     (define-values (bindings getter setter) (place-parts place))
     (define v (gensym* "v"))
     (with-bindings bindings `(let ((,v ,getter)) ,(setter `(cdr ,v)) (car-safe ,v)))]))

(define (expand-modify place make-value)
  (cond
    [(symbol? place) `(setq ,place ,(make-value place))]
    [else
     (define-values (bindings getter setter) (place-parts place))
     (with-bindings bindings (setter (make-value getter)))]))

(define (incf place [delta 1]) (expand-modify place (lambda (g) (if (eqv? delta 1) `(1+ ,g) `(+ ,g ,delta)))))
(define (decf place [delta 1]) (expand-modify place (lambda (g) (if (eqv? delta 1) `(1- ,g) `(- ,g ,delta)))))
(fset! 'cl-incf (cons 'macro incf))
(fset! 'incf (cons 'macro incf))
(fset! 'cl-decf (cons 'macro decf))
(fset! 'decf (cons 'macro decf))

(define-macro (cl-pushnew value place . keys)
  (expand-modify place (lambda (g) `(cl-adjoin ,value ,g ,@keys))))

(define-macro (cl-callf f place . args)
  (expand-modify place (lambda (g) (if (symbol? f) `(,f ,g ,@args) `(funcall ,f ,g ,@args)))))

(define-macro (cl-callf2 f arg place . args)
  (expand-modify place (lambda (g) (if (symbol? f) `(,f ,arg ,g ,@args) `(funcall ,f ,arg ,g ,@args)))))


;; (cl-letf ((PLACE VALUE) ...) BODY...): bind places for the dynamic extent of BODY.
(define-macro (cl-letf bindings . body)
  (let loop ([bs (list-copy* bindings)])
    (cond
      [(null? bs) `(progn ,@body)]
      [else
       (define place (car (car bs)))
       (define value (cadr (car bs)))
       (cond
         [(symbol? place) `(let ((,place ,value)) ,(loop (cdr bs)))]
         [else
          (define-values (pb getter setter) (place-parts place))
          (define old (gensym* "old"))
          (define getter*
            ;; A void function cell reads as nil rather than signalling.
            (if (eq? (car getter) 'symbol-function) getter getter))
          `(let* (,@pb (,old ,getter*))
             (unwind-protect
                 (progn ,(setter value) ,(loop (cdr bs)))
               ,(setter old)))])])))

(define-macro (cl-letf* bindings . body)
  (if (null? bindings)
      `(progn ,@body)
      `(cl-letf (,(car bindings)) (cl-letf* ,(cdr bindings) ,@body))))

;; User-defined setters.
(defprim (edom--define-setter name f)
  (hash-set! setters name
             (lambda (v args) (apply (resolve-function f) v args)))
  name)

(define-macro (gv-define-setter name arglist . body)
  `(edom--define-setter ',name (function (lambda ,arglist ,@body))))

(define-macro (gv-define-simple-setter name setter . rest)
  (define fix? (and (pair? rest) (truthy? (car rest))))
  (define v (gensym* "v"))
  `(edom--define-setter
    ',name
    (function (lambda (val &rest args)
                ,(if fix?
                     `(list 'let (list (list ',v val))
                            (append (list ',setter) args (list ',v))
                            ',v)
                     `(append (list ',setter) args (list val)))))))

(define-macro (defsetf name . rest)
  (cond
    [(and (pair? rest) (symbol? (car rest)) (not (null? (car rest))))
     `(gv-define-simple-setter ,name ,(car rest) ,@(cdr rest))]
    [else
     ;; (defsetf NAME ARGLIST (STORE) BODY...)
     (define arglist (car rest))
     (define store (car (cadr rest)))
     `(edom--define-setter ',name (function (lambda (,store ,@arglist) ,@(cddr rest))))]))

(define-macro (gv-define-expander . _) '())

;; ---------------------------------------------------------------------------------------------
;; pcase

;; Compile a pattern into a test form over `v` (a symbol). The test assigns pattern variables
;; with setq as it goes; `vars` is a box collecting them so the caller can declare them.
(define (pcase-test pat v vars)
  (define (bind! s) (unless (memq s (unbox vars)) (set-box! vars (cons s (unbox vars)))))
  (define (fun-call f arg)
    (cond [(symbol? f) (list f arg)]
          [(and (pair? f) (memq (car f) '(lambda function))) (list 'funcall f arg)]
          [(pair? f) (append f (list arg))]
          [else (signal 'error (list (format "Invalid pcase function: ~s" f)))]))
  (let test ([pat pat] [v v])
    (define (sub pat form)
      (if (symbol? form)
          (test pat form)
          (let ([tmp (gensym* "x")])
            `(let ((,tmp ,form)) ,(test pat tmp)))))
    (cond
      [(eq? pat '_) 't]
      [(self-quoting? pat) `(equal ,v ,pat)]
      [(symbol? pat) (bind! pat) `(progn (setq ,pat ,v) t)]
      [(not (pair? pat)) `(equal ,v ',pat)]
      [else
       (case (car pat)
         [(quote)
          (define val (cadr pat))
          (if (or (symbol? val) (null? val) (exact-integer? val)) `(eq ,v ',val) `(equal ,v ',val))]
         [(pred)
          (define f (cadr pat))
          (if (and (pair? f) (eq? (car f) 'not))
              `(not ,(fun-call (cadr f) v))
              (fun-call f v))]
         [(guard) (cadr pat)]
         [(and) `(and ,@(map (lambda (p) (test p v)) (list-copy* (cdr pat))))]
         [(or) `(or ,@(map (lambda (p) (test p v)) (list-copy* (cdr pat))))]
         [(app) (sub (caddr pat) (fun-call (cadr pat) v))]
         [(cl-type) `(cl-typep ,v ',(cadr pat))]
         [(let) (sub (cadr pat) (caddr pat))]
         [else
          (cond
            [(eq? (car pat) bq-symbol) (qpat (cadr pat) v test sub)]
            ;; A pattern defined with `pcase-defmacro' (manual, "Extending pcase").
            [(and (symbol? (car pat))
                  (let ([f (el-get (car pat) 'pcase-macroexpander)])
                    (and (not (null? f)) f)))
             => (lambda (f) (test (el-apply f (cdr pat)) v))]
            [else (signal 'error (list (format "Unknown pcase pattern: ~s" pat)))])])])))

;; Backquote-style pattern.
(define (qpat q v test sub)
  (cond
    [(unquote-form? q unquote-symbol) (test (cadr q) v)]
    [(pair? q)
     `(and (consp ,v)
           ,(let ([a (gensym* "x")]) `(let ((,a (car ,v))) ,(qpat (car q) a test sub)))
           ,(let ([d (gensym* "x")]) `(let ((,d (cdr ,v))) ,(qpat (cdr q) d test sub))))]
    [(vector? q)
     `(and (vectorp ,v)
           (= (length ,v) ,(vector-length q))
           ,@(for/list ([p (in-vector q)] [i (in-naturals)])
               (let ([e (gensym* "x")]) `(let ((,e (aref ,v ,i))) ,(qpat p e test sub)))))]
    [(null? q) `(null ,v)]
    [(or (symbol? q) (exact-integer? q)) `(eq ,v ',q)]
    [else `(equal ,v ',q)]))

(define (expand-pcase expr clauses exhaustive?)
  (define v (gensym* "val"))
  `(let ((,v ,expr))
     ,(let loop ([clauses (list-copy* clauses)])
        (cond
          [(null? clauses)
           (if exhaustive? `(error "No clause matching `%S'" ,v) '())]
          [else
           (define clause (car clauses))
           (define vars (box '()))
           (define test (pcase-test (car clause) v vars))
           `(let ,(reverse (unbox vars))
              (if ,test
                  (progn ,@(cdr clause))
                  ,(loop (cdr clauses))))]))))

(define-macro (pcase expr . clauses) (expand-pcase expr clauses #f))

(define-macro (pcase-defmacro name args . body)
  (define expander (string->symbol (format "~a--pcase-macroexpander" name)))
  (define forms (if (and (pair? body) (string? (car body)) (pair? (cdr body))) (cdr body) body))
  `(progn (defun ,expander ,args ,@forms)
          (put ',name 'pcase-macroexpander (function ,expander))
          ',name))
(define-macro (pcase-exhaustive expr . clauses) (expand-pcase expr clauses #t))

;; Destructuring binding: patterns are assumed to match; missing parts bind nil.
(define (expand-pcase-let* bindings body)
  (cond
    [(null? bindings) `(progn ,@body)]
    [else
     (define b (car bindings))
     (define pat (if (pair? b) (car b) b))
     (define init (if (and (pair? b) (pair? (cdr b))) (cadr b) '()))
     (cond
       [(and (symbol? pat) (not (eq? pat '_)))
        `(let ((,pat ,init)) ,(expand-pcase-let* (cdr bindings) body))]
       [else
        (define v (gensym* "val"))
        (define vars (box '()))
        (define test (pcase-test pat v vars))
        `(let* ((,v ,init) ,@(reverse (unbox vars)))
           ,test
           ,(expand-pcase-let* (cdr bindings) body))])]))

(define-macro (pcase-let* bindings . body) (expand-pcase-let* (list-copy* bindings) body))

(define-macro (pcase-let bindings . body)
  ;; Evaluate all inits first, then destructure.
  (define bs (list-copy* bindings))
  (define temps (map (lambda (_) (gensym* "init")) bs))
  `(let ,(map (lambda (t b) (list t (if (and (pair? b) (pair? (cdr b))) (cadr b) '()))) temps bs)
     ,(expand-pcase-let* (map (lambda (t b) (list (if (pair? b) (car b) b) t)) temps bs) body)))

(define-macro (pcase-dolist spec . body)
  (define tmp (gensym* "el"))
  `(dolist (,tmp ,(cadr spec))
     (pcase-let* ((,(car spec) ,tmp)) ,@body)))

(define-macro (pcase-lambda params . body)
  (define-values (new-params bindings)
    (for/fold ([ps '()] [bs '()] #:result (values (reverse ps) (reverse bs)))
              ([p (in-list (list-copy* params))])
      (if (symbol? p)
          (values (cons p ps) bs)
          (let ([t (gensym* "arg")]) (values (cons t ps) (cons (list p t) bs))))))
  `(function (lambda ,new-params (pcase-let* ,bindings ,@body))))

(define-macro (pcase-setq . pairs)
  (unless (even? (length pairs)) (signal 'wrong-number-of-arguments (list 'pcase-setq (length pairs))))
  (let loop ([ps pairs] [acc '()])
    (cond
      [(null? ps) `(progn ,@(reverse acc) ())]
      [else
       (define pat (car ps))
       (define v (gensym* "val"))
       (define vars (box '()))
       (define test (pcase-test pat v vars))
       ;; The variables are assigned, not bound; as in pcase-let the pattern is assumed to
       ;; match, so a variable the value has no part for is set to nil.
       (loop (cddr ps)
             (cons `(let ((,v ,(cadr ps)))
                      ,@(if (symbol? pat) '() (map (lambda (x) `(setq ,x ())) (unbox vars)))
                      ,test)
                   acc))])))

;; ---------------------------------------------------------------------------------------------
;; cl-case and friends

(define (expand-case expr clauses error-form)
  (define v (gensym* "v"))
  `(let ((,v ,expr))
     (cond
       ,@(for/list ([c (in-list (list-copy* clauses))])
           (define keys (car c))
           (define body (if (null? (cdr c)) '(()) (cdr c)))
           (cond
             [(memq keys '(t otherwise)) `(t ,@body)]
             [(null? keys) `(() ,@body)]
             [(pair? keys) `((memql ,v ',keys) ,@body)]
             [else `((eql ,v ',keys) ,@body)]))
       ,@(if error-form (list `(t ,(error-form v))) '()))))

(define-macro (cl-case expr . clauses) (expand-case expr clauses #f))
(define-macro (cl-ecase expr . clauses)
  (expand-case expr clauses (lambda (v) `(error "cl-ecase failed: %s, %s" ,v ',(map car clauses)))))

(define (expand-typecase expr clauses error?)
  (define v (gensym* "v"))
  `(let ((,v ,expr))
     (cond
       ,@(for/list ([c (in-list (list-copy* clauses))])
           (define body (if (null? (cdr c)) '(()) (cdr c)))
           (if (memq (car c) '(t otherwise))
               `(t ,@body)
               `((cl-typep ,v ',(car c)) ,@body)))
       ,@(if error? (list `(t (error "cl-etypecase failed: %s" ,v))) '()))))

(define-macro (cl-typecase expr . clauses) (expand-typecase expr clauses #f))
(define-macro (cl-etypecase expr . clauses) (expand-typecase expr clauses #t))
