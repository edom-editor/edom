#lang racket/base
;; cl-lib macros that need real work: Common Lisp lambda lists (cl-defun, cl-defmacro,
;; cl-function, cl-destructuring-bind) and cl-loop.

(require racket/list
         "core.rkt"
         "macros.rkt")

;; ---------------------------------------------------------------------------------------------
;; Lambda lists

(define ll-keywords '(&optional &rest &body &key &aux &allow-other-keys &whole &environment))

(define (simple-lambda-list? ll)
  (let loop ([ll ll])
    (cond [(null? ll) #t]
          [(not (pair? ll)) #f]
          [(memq (car ll) '(&key &aux &body &whole &environment &allow-other-keys)) #f]
          [(not (symbol? (car ll))) #f]
          [else (loop (cdr ll))])))

;; let* bindings that destructure the list held in variable `src` according to `ll`.
(define (ll-bindings ll src)
  (define p (gensym* "p"))
  (define out (list (list p src)))
  ;; The keywords &key accepts, and the list they are looked up in, to refuse others.
  (define keys '())
  (define key-list #f)
  (define allow-other? (and (memq '&allow-other-keys (let flat ([l ll]) (if (pair? l) (cons (car l) (flat (cdr l))) '()))) #t))
  (define (emit! b) (set! out (cons b out)))
  (define (var-and-default item)
    (if (pair? item)
        (values (car item)
                (if (pair? (cdr item)) (cadr item) '())
                (if (and (pair? (cdr item)) (pair? (cddr item))) (caddr item) #f))
        (values item '() #f)))
  (define (bind-pattern! pat form)
    (cond [(symbol? pat) (emit! (list pat form))]
          [else
           (define g (gensym* "d"))
           (emit! (list g form))
           (for-each emit! (ll-bindings pat g))]))
  (let loop ([ll ll] [mode 'req])
    (cond
      [(null? ll) (void)]
      [(not (pair? ll)) (emit! (list ll p))]           ; dotted rest
      [else
       (define item (car ll))
       (cond
         [(eq? item '&optional) (loop (cdr ll) 'opt)]
         [(memq item '(&rest &body))
          (bind-pattern! (cadr ll) p)
          (loop (cddr ll) 'rest)]
         [(eq? item '&key)
          (set! key-list (gensym* "keys"))
          (emit! (list key-list p))
          (loop (cdr ll) 'key)]
         [(eq? item '&aux) (loop (cdr ll) 'aux)]
         [(eq? item '&allow-other-keys) (loop (cdr ll) mode)]
         [(eq? item '&whole) (emit! (list (cadr ll) p)) (loop (cddr ll) mode)]
         [(eq? item '&environment) (emit! (list (cadr ll) '())) (loop (cddr ll) mode)]
         [else
          (case mode
            [(req)
             (bind-pattern! item `(car ,p))
             (emit! (list p `(cdr ,p)))]
            [(opt)
             (define-values (var default svar) (var-and-default item))
             (when svar (emit! (list svar `(if ,p t))))
             (bind-pattern! var `(if ,p (car ,p) ,default))
             (emit! (list p `(cdr ,p)))]
            [(key)
             (define-values (spec default svar) (var-and-default item))
             (define-values (kw var)
               (if (pair? spec)
                   (values (car spec) (cadr spec))
                   (values (string->symbol (format ":~a" spec)) spec)))
             (define g (gensym* "k"))
             (set! keys (cons kw keys))
             (emit! (list g `(plist-member ,p ',kw)))
             (when svar (emit! (list svar `(if ,g t))))
             (bind-pattern! var `(if ,g (car (cdr ,g)) ,default))]
            [(aux)
             (define-values (var default _) (var-and-default item))
             (emit! (list var default))]
            [else (signal 'error (list (format "Malformed lambda list near ~s" item)))])
          (loop (cdr ll) mode)])]))
  (when (and key-list (not allow-other?))
    (emit! (list (gensym* "_") `(edom--check-keys ,key-list ',(reverse keys)))))
  (reverse out))

;; Keyword arguments other than those named are an error, unless :allow-other-keys is
;; given a non-nil value (cl-lib manual, "Argument Lists").
(defprim (edom--check-keys plist allowed)
  (unless (truthy? (plist-lookup plist ':allow-other-keys '()))
    (let loop ([l plist])
      (when (pair? l)
        (unless (or (memq (car l) allowed) (eq? (car l) ':allow-other-keys))
          (signal 'error (list (format "Keyword argument ~a not one of ~a"
                                       (car l) allowed))))
        (loop (if (pair? (cdr l)) (cddr l) '())))))
  '())

;; Split a body into leading docstring/declare/interactive forms and the rest.
(define (split-header body)
  (let loop ([body body] [header '()])
    (cond [(and (pair? body) (pair? (cdr body)) (string? (car body)) (null? header))
           (loop (cdr body) (cons (car body) header))]
          [(and (pair? body) (pair? (car body)) (memq (caar body) '(declare interactive)))
           (loop (cdr body) (cons (car body) header))]
          [else (values (reverse header) body)])))

(define (mentions? tree sym)
  (let loop ([t tree])
    (cond [(pair? t) (or (loop (car t)) (loop (cdr t)))]
          [else (eq? t sym)])))

(define (expand-cl-lambda ll body [block-name #f])
  (define-values (header forms) (split-header body))
  (define forms*
    (if (and block-name (mentions? forms 'cl-return-from))
        (list `(cl-block ,block-name ,@forms))
        forms))
  (cond
    [(simple-lambda-list? ll) (values ll (append header forms*))]
    [else
     (define args (gensym* "args"))
     (values `(&rest ,args)
             (append header (list `(let* ,(ll-bindings ll args) ,@forms*))))]))

(define-macro (cl-defun name ll . body)
  (define-values (params new-body) (expand-cl-lambda ll body name))
  `(defun ,name ,params ,@new-body))
(define-macro (cl-defsubst name ll . body)
  (define-values (params new-body) (expand-cl-lambda ll body name))
  `(defun ,name ,params ,@new-body))
(define-macro (cl-defmacro name ll . body)
  (define-values (params new-body) (expand-cl-lambda ll body name))
  `(defmacro ,name ,params ,@new-body))
(define-macro (cl-function f)
  (cond [(and (pair? f) (eq? (car f) 'lambda))
         (define-values (params new-body) (expand-cl-lambda (cadr f) (cddr f)))
         `(function (lambda ,params ,@new-body))]
        [else `(function ,f)]))
(define-macro (cl-destructuring-bind ll expr . body)
  (define v (gensym* "v"))
  `(let* ((,v ,expr) ,@(ll-bindings ll v)) ,@body))

;; ---------------------------------------------------------------------------------------------
;; cl-loop
;;
;; Supported clauses: named; with; for/as VAR in/on/across/from/upfrom/downfrom/to/upto/below/
;; downto/above/by/=/then/being the elements|hash-keys|hash-values of/in-ref; repeat; while;
;; until; always; never; thereis; collect/append/nconc/concat/vconcat/sum/count/maximize/minimize
;; [into VAR]; if/when/unless ... [else ...] [end] with `and`; do; return; initially; finally
;; [return].

(define (loop-kw? x names) (and (symbol? x) (memq x names) #t))

(define accumulation-words
  '(collect collecting append appending nconc nconcing concat vconcat sum summing count counting
            maximize maximizing minimize minimizing))

(define-macro (cl-loop . clauses)
  (cond
    ;; (cl-loop FORMS...) with no keywords loops forever.
    [(andmap pair? clauses) `(cl-block () (while t ,@clauses))]
    [else (expand-loop clauses)]))

(define (expand-loop clauses)
  (define name '())
  (define bindings '())        ; let* bindings, reversed
  (define pre-tests '())       ; loop continues while all are non-nil (checked before the body)
  (define body '())            ; reversed
  (define steps '())           ; run after the body, reversed
  (define initially '())
  (define finally '())
  (define finally-return #f)
  (define result-var #f)       ; implicit accumulation variable
  (define result-form #f)
  (define default-result '())
  (define (bind! v init) (set! bindings (cons (list v init) bindings)))
  (define (destructure var value)
    ;; Forms assigning VALUE to VAR, which may be a symbol or a cons pattern.
    (cond [(null? var) '()]
          [(symbol? var) (list `(setq ,var ,value))]
          [else
           (define g (gensym* "d"))
           (bind! g '())
           (cons `(setq ,g ,value)
                 (let walk ([pat var] [form g])
                   (cond [(null? pat) '()]
                         [(symbol? pat) (list `(setq ,pat ,form))]
                         [else (append (walk (car pat) `(car ,form))
                                       (walk (cdr pat) `(cdr ,form)))])))]))
  (define (declare-vars! var)
    (cond [(null? var) (void)]
          [(symbol? var) (bind! var '())]
          [else (declare-vars! (car var)) (declare-vars! (cdr var))]))

  (define (accumulate! word form into)
    (define var (or into
                    (begin (unless result-var
                             (set! result-var (gensym* "acc"))
                             (bind! result-var '()))
                           result-var)))
    (when (and into (not (assq into bindings))) (bind! into '()))
    (define kind
      (case word
        [(collect collecting) 'collect] [(append appending) 'append] [(nconc nconcing) 'nconc]
        [(concat) 'concat] [(vconcat) 'vconcat] [(sum summing) 'sum] [(count counting) 'count]
        [(maximize maximizing) 'max] [(minimize minimizing) 'min]))
    (unless into
      (case kind
        [(collect append nconc) (set! result-form `(nreverse ,var))]
        [(sum count) (set! default-result 0) (set! result-form `(or ,var 0))]
        [else (set! result-form var)]))
    (case kind
      ;; Lists accumulate reversed when the variable is implicit.
      [(collect) (if into `(setq ,var (nconc ,var (list ,form))) `(setq ,var (cons ,form ,var)))]
      [(append) (if into `(setq ,var (append ,var ,form)) `(setq ,var (nconc (reverse ,form) ,var)))]
      [(nconc) (if into `(setq ,var (nconc ,var ,form)) `(setq ,var (nconc (nreverse ,form) ,var)))]
      [(concat) `(setq ,var (concat ,var ,form))]
      [(vconcat) `(setq ,var (vconcat ,var ,form))]
      [(sum) `(setq ,var (+ (or ,var 0) ,form))]
      [(count) `(setq ,var (+ (or ,var 0) (if ,form 1 0)))]
      [(max) (let ([t (gensym* "t")]) `(let ((,t ,form)) (setq ,var (if ,var (max ,var ,t) ,t))))]
      [(min) (let ([t (gensym* "t")]) `(let ((,t ,form)) (setq ,var (if ,var (min ,var ,t) ,t))))]))

  ;; Parse one body clause (the kind allowed after if/when/unless). Returns (values form rest).
  (define (parse-action cs)
    (define word (car cs))
    (cond
      [(loop-kw? word accumulation-words)
       (define form (cadr cs))
       (define rest (cddr cs))
       (if (and (pair? rest) (eq? (car rest) 'into))
           (values (accumulate! word form (cadr rest)) (cddr rest))
           (values (accumulate! word form #f) rest))]
      [(loop-kw? word '(do doing))
       (let loop ([cs (cdr cs)] [forms '()])
         (if (and (pair? cs) (pair? (car cs)))
             (loop (cdr cs) (cons (car cs) forms))
             (values `(progn ,@(reverse forms)) cs)))]
      [(eq? word 'return)
       (values `(cl-return-from ,name ,(cadr cs)) (cddr cs))]
      [(loop-kw? word '(if when unless))
       (define test (if (eq? word 'unless) `(not ,(cadr cs)) (cadr cs)))
       (define (parse-chain cs)
         (define-values (form rest) (parse-action cs))
         (if (and (pair? rest) (eq? (car rest) 'and))
             (let-values ([(more rest2) (parse-chain (cdr rest))])
               (values (cons form more) rest2))
             (values (list form) rest)))
       (define-values (then rest) (parse-chain (cddr cs)))
       (define-values (else rest2)
         (if (and (pair? rest) (eq? (car rest) 'else))
             (parse-chain (cdr rest))
             (values '() rest)))
       (define rest3 (if (and (pair? rest2) (eq? (car rest2) 'end)) (cdr rest2) rest2))
       (values `(let ((it ,test)) (if it (progn ,@then) ,@else)) rest3)]
      [else (signal 'error (list (format "cl-loop: unknown clause ~s" word)))]))

  (define (parse-for cs)
    ;; cs starts after `for`. Returns the remaining clauses.
    (define var (car cs))
    (define word (cadr cs))
    (define (words-until-clause cs)
      ;; Collect keyword/value pairs belonging to an arithmetic for clause.
      (let loop ([cs cs] [acc '()])
        (if (and (pair? cs) (loop-kw? (car cs) '(from upfrom downfrom to upto below downto above by)))
            (loop (cddr cs) (cons (cons (car cs) (cadr cs)) acc))
            (values (reverse acc) cs))))
    (case word
      [(in on in-ref)
       (define tail (gensym* "tail"))
       (define list-form (caddr cs))
       (define-values (by rest)
         (if (and (pair? (cdddr cs)) (eq? (cadddr cs) 'by))
             (values (list-ref cs 4) (list-tail cs 5))
             (values #f (cdddr cs))))
       (bind! tail list-form)
       (declare-vars! var)
       (set! pre-tests (cons (if (eq? word 'on) `(consp ,tail) tail) pre-tests))
       (set! body (append (reverse (destructure var (if (eq? word 'on) tail `(car ,tail)))) body))
       (set! steps (cons `(setq ,tail ,(if by `(funcall ,by ,tail) `(cdr ,tail))) steps))
       rest]
      [(across across-ref)
       (define vec (gensym* "vec"))
       (define i (gensym* "i"))
       (bind! vec (caddr cs))
       (bind! i 0)
       (declare-vars! var)
       (set! pre-tests (cons `(< ,i (length ,vec)) pre-tests))
       (set! body (append (reverse (destructure var `(aref ,vec ,i))) body))
       (set! steps (cons `(setq ,i (1+ ,i)) steps))
       (cdddr cs)]
      [(=)
       (define init (caddr cs))
       (define-values (then rest)
         (if (and (pair? (cdddr cs)) (eq? (cadddr cs) 'then))
             (values (list-ref cs 4) (list-tail cs 5))
             (values #f (cdddr cs))))
       (declare-vars! var)
       (cond
         [then
          (define first (gensym* "first"))
          (bind! first 't)
          (set! body (cons `(if ,first
                                (progn ,@(destructure var init) (setq ,first ()))
                                (progn ,@(destructure var then)))
                           body))]
         [else (set! body (append (reverse (destructure var init)) body))])
       rest]
      [(being)
       ;; being the|each KIND of|in SOURCE [using (OTHER VAR)]
       (define kind (list-ref cs 3))
       (define source (list-ref cs 5))
       (define rest (list-tail cs 6))
       (define-values (using rest2)
         (if (and (pair? rest) (eq? (car rest) 'using))
             (values (cadr rest) (cddr rest))
             (values #f rest)))
       (case kind
         [(element elements)
          (parse-for (list* var 'across `(vconcat ,source) rest2))]
         [(hash-key hash-keys hash-value hash-values)
          (define keys? (memq kind '(hash-key hash-keys)))
          (define h (gensym* "h"))
          (define tail (gensym* "tail"))
          (bind! h source)
          (bind! tail `(hash-table-keys ,h))
          (declare-vars! var)
          (when using (bind! (cadr using) '()))
          (set! pre-tests (cons tail pre-tests))
          (set! body
                (append (reverse
                         (append (destructure var (if keys? `(car ,tail) `(gethash (car ,tail) ,h)))
                                 (if using
                                     (list `(setq ,(cadr using)
                                                  ,(if keys? `(gethash (car ,tail) ,h) `(car ,tail))))
                                     '())))
                        body))
          (set! steps (cons `(setq ,tail (cdr ,tail)) steps))
          rest2]
         [else (signal 'edom-unsupported (list 'cl-loop (format "the `being' kind ~s" kind)))])]
      [else
       (define-values (parts rest) (words-until-clause (cdr cs)))
       (when (null? parts) (signal 'error (list (format "cl-loop: bad for clause ~s" word))))
       (define (part . names) (for/or ([p (in-list parts)]) (and (memq (car p) names) p)))
       (define down? (or (part 'downfrom) (part 'downto) (part 'above)))
       (define start (cond [(part 'from 'upfrom 'downfrom) => cdr] [else 0]))
       (define step (cond [(part 'by) => cdr] [else 1]))
       (define limit (part 'to 'upto 'below 'downto 'above))
       (bind! var start)
       (define step-var (if (number? step) step (let ([g (gensym* "step")]) (bind! g step) g)))
       (when limit
         (define lim (if (number? (cdr limit)) (cdr limit) (let ([g (gensym* "limit")]) (bind! g (cdr limit)) g)))
         (set! pre-tests
               (cons (case (car limit)
                       [(to upto) (if down? `(>= ,var ,lim) `(<= ,var ,lim))]
                       [(below) `(< ,var ,lim)]
                       [(downto) `(>= ,var ,lim)]
                       [(above) `(> ,var ,lim)])
                     pre-tests)))
       (set! steps (cons `(setq ,var (,(if down? '- '+) ,var ,step-var)) steps))
       rest]))

  ;; Tests and variable updates must interleave with the body in clause order, so each `for`
  ;; contributes a test checked at the top and the body is a single ordered list; `while` and
  ;; `until` clauses exit from inside the body.
  (define done (gensym* "done"))
  (let parse ([cs clauses])
    (unless (null? cs)
      (define word (car cs))
      (cond
        [(eq? word 'named) (set! name (cadr cs)) (parse (cddr cs))]
        [(eq? word 'with)
         (let loop ([cs (cdr cs)])
           (define var (car cs))
           (define-values (init rest)
             (if (and (pair? (cdr cs)) (eq? (cadr cs) '=))
                 (values (caddr cs) (cdddr cs))
                 (values '() (cdr cs))))
           (cond [(symbol? var) (bind! var init)]
                 [else
                  (declare-vars! var)
                  (define g (gensym* "w"))
                  (bind! g `(progn ,@(destructure var init) ()))])
           (if (and (pair? rest) (eq? (car rest) 'and))
               (loop (cdr rest))
               (parse rest)))]
        [(loop-kw? word '(for as))
         ;; The pre-test of a for clause is pushed into the body in order so later clauses
         ;; see a consistent state.
         (define before pre-tests)
         (define rest (parse-for (cdr cs)))
         (parse (if (and (pair? rest) (eq? (car rest) 'and)) (cons 'for (cdr rest)) rest))]
        [(eq? word 'repeat)
         (define n (gensym* "n"))
         (bind! n (cadr cs))
         (set! pre-tests (cons `(>= (setq ,n (1- ,n)) 0) pre-tests))
         (parse (cddr cs))]
        [(eq? word 'while)
         (set! body (cons `(unless ,(cadr cs) (throw ',done ())) body))
         (parse (cddr cs))]
        [(eq? word 'until)
         (set! body (cons `(when ,(cadr cs) (throw ',done ())) body))
         (parse (cddr cs))]
        [(eq? word 'always)
         (set! default-result 't)
         (set! body (cons `(unless ,(cadr cs) (cl-return-from ,name ())) body))
         (parse (cddr cs))]
        [(eq? word 'never)
         (set! default-result 't)
         (set! body (cons `(when ,(cadr cs) (cl-return-from ,name ())) body))
         (parse (cddr cs))]
        [(eq? word 'thereis)
         (define t (gensym* "t"))
         (set! body (cons `(let ((,t ,(cadr cs))) (when ,t (cl-return-from ,name ,t))) body))
         (parse (cddr cs))]
        [(eq? word 'initially)
         (let loop ([cs (if (eq? (cadr cs) 'do) (cddr cs) (cdr cs))])
           (if (and (pair? cs) (pair? (car cs)))
               (begin (set! initially (cons (car cs) initially)) (loop (cdr cs)))
               (parse cs)))]
        [(eq? word 'finally)
         (cond
           [(eq? (cadr cs) 'return)
            (set! finally-return (list (caddr cs)))
            (parse (cdddr cs))]
           ;; finally (return EXPR) is finally return EXPR.
           [(and (pair? (cadr cs)) (eq? (car (cadr cs)) 'return) (pair? (cdr (cadr cs))))
            (set! finally-return (list (cadr (cadr cs))))
            (parse (cddr cs))]
           [else
            (let loop ([cs (if (eq? (cadr cs) 'do) (cddr cs) (cdr cs))])
              (if (and (pair? cs) (pair? (car cs)))
                  (begin (set! finally (cons (car cs) finally)) (loop (cdr cs)))
                  (parse cs)))])]
        [else
         (define-values (form rest) (parse-action cs))
         (set! body (cons form body))
         (parse rest)])))
  `(cl-block ,name
     (let* ,(reverse bindings)
       ,@(reverse initially)
       (catch ',done
         (while (and ,@(reverse pre-tests) t)
           ,@(reverse body)
           ,@(reverse steps)))
       ,@(reverse finally)
       ,(cond [finally-return (car finally-return)]
              [result-form result-form]
              [else default-result]))))
