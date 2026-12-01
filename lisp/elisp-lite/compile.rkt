#lang racket/base
;; The compiler: an Elisp form becomes a Racket closure taking the runtime environment.
;;
;; Lexical variables are resolved at compile time to (depth, slot) in a chain of frames. A frame
;; is a vector whose slot 0 is the parent frame. Global and special variables go through symbol
;; cells captured in the closure. Function calls fetch the function cell at call time, so
;; redefinition works; a call whose head later turns out to be a macro is expanded on first use.

(require racket/list
         "core.rkt"
         (prefix-in api: "../runtime/api.rkt")
         (only-in "../runtime/source-path.rkt" source-file-string)
         (only-in "../runtime/package.rkt" principal-procedure current-package call-as-package))

(provide (protect-out el-eval
         get-eval-depth
         set-eval-depth!
         void-called-symbols
         function-cell-macro
         el-eval-toplevel
         el-macroexpand-1
         el-macroexpand
         el-macroexpand-all
         define-special-form
         special-form?
         call-interactively
         call-marked-interactive
         in-interactive-call
         interactive-body?
         compile-form
         empty-cenv
         (struct-out cenv)
         parse-body
         el-progn-forms))

;; Compile-time environment. `frames` is a list of frames, innermost first; each frame is a list
;; of variable symbols in slot order. `fenv` maps local function names (cl-flet) to the lexical
;; variables holding them. `menv` maps local macro names (cl-macrolet) to expanders.
(struct cenv (frames fenv menv))
(define empty-cenv (cenv '() '() '()))

(define (extend-frames ce vars) (cenv (cons vars (cenv-frames ce)) (cenv-fenv ce) (cenv-menv ce)))

;; Find `sym`: returns (values depth slot) or (values #f #f). The last match in a frame wins, so
;; let* can rebind a name within one frame.
(define (lookup ce sym)
  (let loop ([frames (cenv-frames ce)] [depth 0])
    (cond
      [(null? frames) (values #f #f)]
      [else
       (define slot
         (let find ([vars (car frames)] [i 1] [found #f])
           (cond [(null? vars) found]
                 [(eq? (car vars) sym) (find (cdr vars) (add1 i) i)]
                 [else (find (cdr vars) (add1 i) found)])))
       (if slot (values depth slot) (loop (cdr frames) (add1 depth)))])))

(define (frame-up env depth)
  (if (eq? depth 0) env (frame-up (vector-ref env 0) (sub1 depth))))

;; ---------------------------------------------------------------------------------------------
;; Special forms

(define special-forms (make-hasheq))
(define (special-form? sym) (hash-has-key? special-forms sym))

(define-syntax-rule (define-special-form (name form ce) body ...)
  (begin
    (hash-set! special-forms 'name (lambda (form ce) body ...))
    ;; A marker in the function cell so fboundp and special-form-p can see it.
    (fset! 'name (cons 'special-form 'name))))

(define (const v) (lambda (env) v))

(define (macro-of head ce)
  (cond
    [(assq head (cenv-menv ce)) => cdr]
    [(assq head (cenv-fenv ce)) #f]
    [else (function-cell-macro head)]))

;; The macro object a symbol's function cell holds, directly or through aliases, or #f.
(define (function-cell-macro sym)
  (define f (cell-function (sym-cell sym)))
  (cond [(macro-object? f) f]
        [(and (symbol? f) (not (null? f)))
         (let ([g (indirect-function f)]) (and (macro-object? g) g))]
        [else #f]))

(define (expand-macro-call expander form)
  (apply (if (procedure? expander) expander (macro-expander expander)) (list-copy* (cdr form))))

;; Compile the call `x` of macro `m` (an expander, or a macro object of a function cell).
;; A macro a guarded package made expands into that package's code, wherever it is used
;; (SEC-0092): in the owner's code, or another principal's, its expansion is compiled as the
;; package (a lambda in it runs as the package) and runs as the package, under its guard.
;; In code of the same package it is the package's own code.
(define (compile-macro-call m x ce)
  (define p (and (not (procedure? m)) (foreign-macro-principal m)))
  (define (compile)
    ;; A macro call whose expansion signals is an error when it runs, not when it is
    ;; compiled: Emacs's eager expansion falls back to expanding lazily.
    (define expansion
      (with-handlers ([el-signal? (lambda (e) (lambda (env) (raise e)))])
        (list (expand-macro-call m x))))
    (if (procedure? expansion) expansion (compile-form (car expansion) ce)))
  (cond
    [p
     (define c (parameterize ([current-package p]) (compile)))
     (lambda (env) (call-as-package p (lambda () (c env))))]
    [else (compile)]))

(define (compile-form x ce)
  (cond
    [(symbol? x) (compile-variable-ref x ce)]
    [(pair? x)
     (define head (car x))
     (cond
       [(symbol? head)
        (cond
          [(assq head (cenv-fenv ce))
           => (lambda (p) (compile-form (list* 'funcall (cdr p) (cdr x)) ce))]
          [(assq head (cenv-menv ce))
           => (lambda (p) (compile-form (expand-macro-call (cdr p) x) ce))]
          [(hash-ref special-forms head #f) => (lambda (sf) (sf x ce))]
          [(macro-of head ce) => (lambda (m) (compile-macro-call m x ce))]
          [else (compile-call x ce)])]
       [(and (pair? head) (eq? (car head) 'lambda))
        (compile-form (list* 'funcall (list 'function head) (cdr x)) ce)]
       [(null? head) (lambda (env) (signal 'void-function (list '())))]
       [else (lambda (env) (signal 'invalid-function (list head)))])]
    [else (const x)]))

(define (compile-variable-ref x ce)
  (cond
    [(eq? x 't) (const 't)]
    [(keyword-symbol? x) (const x)]
    [else
     (define-values (depth slot) (lookup ce x))
     (cond
       [(not depth)
        (define c (sym-cell x))
        (lambda (env)
          (define v (cell-value c))
          (cond [(eq? v unbound) (signal 'void-variable (list x))]
                [(cell-owner-only c) (owner-only-read c v)]
                [else v]))]
       [(eq? depth 0) (lambda (env) (vector-ref env slot))]
       [(eq? depth 1) (lambda (env) (vector-ref (vector-ref env 0) slot))]
       [(eq? depth 2) (lambda (env) (vector-ref (vector-ref (vector-ref env 0) 0) slot))]
       [else (lambda (env) (vector-ref (frame-up env depth) slot))])]))

(define (compile-setter x ce)
  (define-values (depth slot) (lookup ce x))
  (cond
    [(not depth)
     (define c (sym-cell x))
     (lambda (env v)
       (when (cell-constant? c) (signal 'setting-constant (list x)))
       (check-owner-write! c v)
       (set-cell-value! c v))]
    [(eq? depth 0) (lambda (env v) (vector-set! env slot v))]
    [(eq? depth 1) (lambda (env v) (vector-set! (vector-ref env 0) slot v))]
    [else (lambda (env v) (vector-set! (frame-up env depth) slot v))]))

(define (compile-body forms ce)
  (cond
    [(null? forms) (const '())]
    [(not (pair? forms)) (lambda (env) (wrong-type 'listp forms))]
    [(null? (cdr forms)) (compile-form (car forms) ce)]
    [(null? (cddr forms))
     (let ([a (compile-form (car forms) ce)] [b (compile-form (cadr forms) ce)])
       (lambda (env) (a env) (b env)))]
    [else
     (let ([a (compile-form (car forms) ce)] [rest (compile-body (cdr forms) ce)])
       (lambda (env) (a env) (rest env)))]))

;; Every symbol compiled in function position, for reporting unimplemented functions.
(define called-symbols (make-hasheq))
(define (void-called-symbols)
  (sort (for/list ([(s _) (in-hash called-symbols)]
                   #:when (null? (cell-function (sym-cell s))))
          s)
        symbol<?))

;; A call to a global function. Arguments are evaluated left to right, then the function cell
;; is read.
(define (compile-call x ce)
  (define head (car x))
  (define c (sym-cell head))
  (define args (let loop ([a (cdr x)])
                 (cond [(pair? a) (cons (compile-form (car a) ce) (loop (cdr a)))]
                       [else '()])))
  ;; Taken when the cell does not hold a procedure: alias, late macro, or void.
  (define late #f)
  (hash-set! called-symbols head #t)
  (define (slow env)
    (define f (or (function-cell-macro head) (cell-function c)))
    (cond
      [(macro-object? f)
       (unless late (set! late (compile-macro-call f x ce)))
       (late env)]
      [(and (pair? f) (eq? (car f) 'special-form)) (signal 'invalid-function (list head))]
      [else (apply (resolve-function head) (map (lambda (a) (a env)) args))]))
  (case (length args)
    [(0) (lambda (env)
           (let ([f (cell-function c)]) (if (procedure? f) (f) (slow env))))]
    [(1) (let ([a (car args)])
           (lambda (env)
             (let ([f (cell-function c)]) (if (procedure? f) (f (a env)) (slow env)))))]
    [(2) (let ([a (car args)] [b (cadr args)])
           (lambda (env)
             (let ([f (cell-function c)]) (if (procedure? f) (f (a env) (b env)) (slow env)))))]
    [(3) (let ([a (car args)] [b (cadr args)] [d (caddr args)])
           (lambda (env)
             (let ([f (cell-function c)])
               (if (procedure? f) (f (a env) (b env) (d env)) (slow env)))))]
    [else (lambda (env)
            (let ([f (cell-function c)])
              (if (procedure? f)
                  (apply f (let loop ([as args])
                             (if (null? as) '() (let ([v ((car as) env)]) (cons v (loop (cdr as)))))))
                  (slow env))))]))

;; ---------------------------------------------------------------------------------------------
;; Lambda

;; Nesting depth of Elisp function calls, to turn runaway recursion into an Elisp error instead
;; of exhausting memory. Non-local exits skip the decrement, so every construct that catches
;; one (catch, condition-case, the Racket entry points) restores the depth it started with.
;; The running thread's own (R118); a thread starts at its creator's depth.
(define eval-depth-cell (make-thread-cell 0 #t))
(define (get-eval-depth) (thread-cell-ref eval-depth-cell))
(define (set-eval-depth! d) (thread-cell-set! eval-depth-cell d))

;; The bound holds at every depth, for any exact positive integer; any other value is 1600
;; (spec/lisp/elisp-lite.md#R105).
(define depth-cell (sym-cell 'max-lisp-eval-depth))
(define (check-depth d)
  (define set (cell-value depth-cell))
  (define limit (if (exact-positive-integer? set) set 1600))
  (when (> d limit)
    (signal 'excessive-lisp-nesting (list limit))))

(define-syntax-rule (run-body body-c frame)
  (let ([d (add1 (get-eval-depth))])
    (check-depth d)
    (set-eval-depth! d)
    (begin0 (body-c frame)
            (set-eval-depth! (sub1 d)))))

;; Split a function body into (values docstring declare-forms interactive-form-or-#f body).
(define (parse-body body)
  (let loop ([body body] [doc #f] [decls '()] [inter #f])
    (cond
      [(and (pair? body) (string? (car body)) (pair? (cdr body)) (not doc) (not inter))
       (loop (cdr body) (car body) decls inter)]
      [(and (pair? body) (pair? (car body)) (eq? (caar body) 'declare))
       (loop (cdr body) doc (append decls (list-copy* (cdar body))) inter)]
      [(and (pair? body) (pair? (car body)) (eq? (caar body) 'interactive) (not inter))
       (loop (cdr body) doc decls (car body))]
      [else (values doc decls inter body)])))

(define (parse-params params)
  (let loop ([ps params] [mode 'req] [req '()] [opt '()] [rest #f])
    (cond
      [(null? ps) (values (reverse req) (reverse opt) rest)]
      [(not (pair? ps)) (signal 'invalid-function (list (list 'lambda params)))]
      [(eq? (car ps) '&optional) (loop (cdr ps) 'opt req opt rest)]
      [(eq? (car ps) '&rest)
       (if (and (pair? (cdr ps)) (symbol? (cadr ps)))
           (loop (cddr ps) 'done req opt (cadr ps))
           (signal 'invalid-function (list (list 'lambda params))))]
      [(not (symbol? (car ps))) (signal 'invalid-function (list (list 'lambda params)))]
      [(eq? mode 'req) (loop (cdr ps) mode (cons (car ps) req) opt rest)]
      [(eq? mode 'opt) (loop (cdr ps) mode req (cons (car ps) opt) rest)]
      [else (signal 'invalid-function (list (list 'lambda params)))])))

;; Compile (lambda PARAMS . BODY). Returns a closure-maker: env -> procedure.
;; `called-interactively-p' (manual, "Distinguish Interactive"): `call-interactively' (and
;; `funcall-interactively', and a command run from a key) marks the call it makes; the body
;; of the first command (a function with an `interactive' form) entered in it takes the
;; mark, so calls it makes are not interactive. The mark is the call depth of that body:
;; as in Emacs, only that body's own forms see it, not the functions it calls.
(define interactive-pending (make-parameter #f))
(define in-interactive-call (make-parameter #f)) ; #f, or the depth of the command's body
(define (call-marked-interactive proc args)
  (parameterize ([interactive-pending #t]) (apply proc args)))
(define (command-entry body-c)
  (lambda (fr)
    (parameterize ([in-interactive-call (and (interactive-pending) (get-eval-depth))]
                   [interactive-pending #f])
      (body-c fr))))
;; Whether the code running now is the body of a command called interactively.
(define (interactive-body?)
  (define d (in-interactive-call))
  (and d (= d (get-eval-depth))))

(define (compile-lambda params body ce [name '()])
  (define-values (req opt rest) (parse-params params))
  (define-values (doc decls inter forms0) (parse-body body))
  (define forms forms0)
  (define all-params (append req opt (if rest (list rest) '())))
  ;; Parameters that are special variables are bound dynamically around the body.
  (define specials (filter (lambda (p) (cell-special? (sym-cell p))) all-params))
  (define slot-names
    (map (lambda (p) (if (memq p specials) (string->uninterned-symbol (symbol->string p)) p))
         all-params))
  (define ce* (extend-frames ce slot-names))
  (define body-c
    (if (null? specials)
        (compile-body forms ce*)
        (compile-form
         (list* 'let
                (for/list ([p (in-list all-params)] [s (in-list slot-names)] #:when (memq p specials))
                  (list p s))
                forms)
         ce*)))
  (when inter (set! body-c (command-entry body-c)))
  (define nreq (length req))
  (define nopt (length opt))
  (define size (+ 1 (length all-params)))
  (define info (and (or doc inter (not (null? name)))
                    (fn-info name params (or doc '()) inter)))
  ;; A function made by a guarded package's code runs as that package, whoever calls it
  ;; (SEC-0084).
  (define principal (guarded-principal))
  (define (finish proc)
    (define made (if principal (principal-procedure principal proc) proc))
    (when info (hash-set! fn-infos made info))
    made)
  (cond
    [(and (zero? nopt) (not rest))
     (case nreq
       [(0) (lambda (env) (finish (lambda () (run-body body-c (vector env)))))]
       [(1) (lambda (env) (finish (lambda (a) (run-body body-c (vector env a)))))]
       [(2) (lambda (env) (finish (lambda (a b) (run-body body-c (vector env a b)))))]
       [(3) (lambda (env) (finish (lambda (a b c) (run-body body-c (vector env a b c)))))]
       [(4) (lambda (env) (finish (lambda (a b c d) (run-body body-c (vector env a b c d)))))]
       [else (lambda (env) (finish (generic-procedure env body-c nreq nopt rest size name)))])]
    [(and (= nreq 1) (zero? nopt) rest)
     (lambda (env) (finish (lambda (a . r) (run-body body-c (vector env a r)))))]
    [(and (= nreq 0) (zero? nopt) rest)
     (lambda (env) (finish (lambda r (run-body body-c (vector env r)))))]
    [(and (= nreq 1) (= nopt 1) (not rest))
     (lambda (env) (finish (case-lambda
                             [(a) (run-body body-c (vector env a '()))]
                             [(a b) (run-body body-c (vector env a b))])))]
    [(and (= nreq 2) (= nopt 1) (not rest))
     (lambda (env) (finish (case-lambda
                             [(a b) (run-body body-c (vector env a b '()))]
                             [(a b c) (run-body body-c (vector env a b c))])))]
    [else (lambda (env) (finish (generic-procedure env body-c nreq nopt rest size name)))]))

(define (generic-procedure env body-c nreq nopt rest size name)
  (define max-args (+ nreq nopt))
  (lambda args
    (define fr (make-vector size '()))
    (vector-set! fr 0 env)
    (let loop ([args args] [i 1])
      (cond
        [(null? args)
         (when (<= i nreq)
           (signal 'wrong-number-of-arguments
                   (list (cons nreq (if rest 'many max-args)) (sub1 i))))]
        [(<= i max-args)
         (vector-set! fr i (car args))
         (loop (cdr args) (add1 i))]
        [rest (vector-set! fr i args)]
        [else
         (signal 'wrong-number-of-arguments
                 (list (cons nreq max-args) (+ max-args (length args))))]))
    (run-body body-c fr)))

(set-box! lambda-list->procedure
          (lambda (f)
            (unless (and (pair? (cdr f)) (proper-list? (cdr f)))
              (signal 'invalid-function (list f)))
            ((compile-lambda (cadr f) (cddr f) empty-cenv) #f)))

(define-special-form (function x ce)
  (define f (cadr x))
  (cond
    [(and (pair? f) (eq? (car f) 'lambda))
     (compile-lambda (cadr f) (cddr f) ce)]
    [(and (symbol? f) (assq f (cenv-fenv ce)))
     => (lambda (p) (compile-form (cdr p) ce))]
    [else (const f)]))

(define-special-form (lambda x ce)
  (compile-lambda (cadr x) (cddr x) ce))

(define-special-form (quote x ce)
  (const (cadr x)))

;; ---------------------------------------------------------------------------------------------
;; Control

(define-special-form (progn x ce) (compile-body (cdr x) ce))

(define-special-form (prog1 x ce)
  (define first (compile-form (cadr x) ce))
  (define rest (compile-body (cddr x) ce))
  (lambda (env) (let ([v (first env)]) (rest env) v)))

(define-special-form (prog2 x ce)
  (define a (compile-form (cadr x) ce))
  (define b (compile-form (caddr x) ce))
  (define rest (compile-body (cdddr x) ce))
  (lambda (env) (a env) (let ([v (b env)]) (rest env) v)))

(define-special-form (if x ce)
  (unless (and (pair? (cdr x)) (pair? (cddr x)))
    (signal 'wrong-number-of-arguments (list 'if (sub1 (length (list-copy* x))))))
  (define test (compile-form (cadr x) ce))
  (define then (compile-form (caddr x) ce))
  (define else (compile-body (cdddr x) ce))
  (lambda (env) (if (truthy? (test env)) (then env) (else env))))

(define-special-form (cond x ce)
  (let loop ([clauses (cdr x)])
    (cond
      [(null? clauses) (const '())]
      [else
       (define clause (car clauses))
       (define test (compile-form (car clause) ce))
       (define rest (loop (cdr clauses)))
       (cond
         [(null? (cdr clause))
          (lambda (env) (let ([v (test env)]) (if (truthy? v) v (rest env))))]
         [else
          (define body (compile-body (cdr clause) ce))
          (lambda (env) (if (truthy? (test env)) (body env) (rest env)))])])))

(define-special-form (and x ce)
  (let loop ([forms (cdr x)])
    (cond
      [(null? forms) (const 't)]
      [(null? (cdr forms)) (compile-form (car forms) ce)]
      [else
       (define a (compile-form (car forms) ce))
       (define rest (loop (cdr forms)))
       (lambda (env) (if (truthy? (a env)) (rest env) '()))])))

(define-special-form (or x ce)
  (let loop ([forms (cdr x)])
    (cond
      [(null? forms) (const '())]
      [(null? (cdr forms)) (compile-form (car forms) ce)]
      [else
       (define a (compile-form (car forms) ce))
       (define rest (loop (cdr forms)))
       (lambda (env) (let ([v (a env)]) (if (truthy? v) v (rest env))))])))

(define-special-form (while x ce)
  (define test (compile-form (cadr x) ce))
  (define body (compile-body (cddr x) ce))
  (lambda (env)
    (let loop ()
      (when (truthy? (test env))
        (body env)
        (loop)))
    '()))

(define-special-form (setq x ce)
  (let loop ([ps (cdr x)])
    (cond
      [(null? ps) (const '())]
      [(null? (cdr ps)) (signal 'wrong-number-of-arguments (list 'setq (length (list-copy* (cdr x)))))]
      [else
       (define sym (car ps))
       (unless (el-symbol? sym) (wrong-type 'symbolp sym))
       ;; Setting nil (or another constant) is an error when it runs, not when it compiles.
       (define set (if (null? sym)
                       (lambda (env v) (signal 'setting-constant (list '())))
                       (compile-setter sym ce)))
       (define val (compile-form (cadr ps) ce))
       (cond
         [(null? (cddr ps)) (lambda (env) (let ([v (val env)]) (set env v) v))]
         [else
          (define rest (loop (cddr ps)))
          (lambda (env) (set env (val env)) (rest env))])])))

;; ---------------------------------------------------------------------------------------------
;; Binding

(define (binding-name b) (if (pair? b) (car b) b))
(define (binding-init b) (if (and (pair? b) (pair? (cdr b))) (cadr b) '()))
(define (special-var? sym) (cell-special? (sym-cell sym)))

;; A variable a let may bind: a symbol other than nil, t and keywords.
(define (check-bindable n)
  (cond [(or (null? n) (eq? n 't) (keyword-symbol? n)) (signal 'setting-constant (list n))]
        [(not (symbol? n)) (wrong-type 'symbolp n)]))

(define-special-form (let x ce)
  (define bindings (list-copy* (cadr x)))
  (define names (map binding-name bindings))
  (for ([n (in-list names)]) (check-bindable n))
  (define inits (map (lambda (b) (compile-form (binding-init b) ce)) bindings))
  (define lexical (filter (lambda (n) (not (special-var? n))) names))
  (cond
    [(null? bindings) (compile-body (cddr x) ce)]
    [(= (length lexical) (length names))
     (define body (compile-body (cddr x) (extend-frames ce names)))
     (case (length names)
       [(1) (let ([a (car inits)])
              (lambda (env) (body (vector env (a env)))))]
       [(2) (let ([a (car inits)] [b (cadr inits)])
              (lambda (env) (body (vector env (a env) (b env)))))]
       [(3) (let ([a (car inits)] [b (cadr inits)] [c (caddr inits)])
              (lambda (env) (body (vector env (a env) (b env) (c env)))))]
       [else
        (define size (add1 (length names)))
        (lambda (env)
          (define fr (make-vector size '()))
          (vector-set! fr 0 env)
          (let loop ([is inits] [i 1])
            (unless (null? is)
              (vector-set! fr i ((car is) env))
              (loop (cdr is) (add1 i))))
          (body fr))])]
    [else
     ;; Mixed or all special: lexical names get a frame, specials are bound dynamically.
     (define body (compile-body (cddr x) (extend-frames ce lexical)))
     (define size (add1 (length lexical)))
     (define plan
       (let loop ([ns names] [slot 1])
         (cond [(null? ns) '()]
               [(special-var? (car ns)) (cons (sym-cell (car ns)) (loop (cdr ns) slot))]
               [else (cons slot (loop (cdr ns) (add1 slot)))])))
     (lambda (env)
       (define fr (make-vector size '()))
       (vector-set! fr 0 env)
       (let loop ([is inits] [plan plan] [cells '()] [vals '()])
         (cond
           [(null? is)
            (call-with-dynamic-bindings cells vals (lambda () (body fr)))]
           [else
            (define v ((car is) env))
            (if (cell? (car plan))
                (loop (cdr is) (cdr plan) (cons (car plan) cells) (cons v vals))
                (begin (vector-set! fr (car plan) v)
                       (loop (cdr is) (cdr plan) cells vals)))])))]))

(define (compile-let* bindings body ce)
  (cond
    [(null? bindings) (compile-body body ce)]
    [(special-var? (binding-name (car bindings)))
     (define c (sym-cell (binding-name (car bindings))))
     (define init (compile-form (binding-init (car bindings)) ce))
     (define rest (compile-let* (cdr bindings) body ce))
     (lambda (env)
       (call-with-dynamic-binding c (init env) (lambda () (rest env))))]
    [else
     ;; A run of lexical bindings shares one frame; each init sees the names before it.
     (define-values (run after)
       (splitf-at bindings (lambda (b) (not (special-var? (binding-name b))))))
     (define names (map binding-name run))
     (for ([n (in-list names)]) (check-bindable n))
     (define inits
       (for/list ([b (in-list run)] [i (in-naturals)])
         (compile-form (binding-init b) (extend-frames ce (take names i)))))
     (define rest (compile-let* after body (extend-frames ce names)))
     (define size (add1 (length names)))
     (if (= size 2)
         (let ([a (car inits)])
           (lambda (env)
             (define fr (vector env '()))
             (vector-set! fr 1 (a fr))
             (rest fr)))
         (lambda (env)
           (define fr (make-vector size '()))
           (vector-set! fr 0 env)
           (let loop ([is inits] [i 1])
             (unless (null? is)
               (vector-set! fr i ((car is) fr))
               (loop (cdr is) (add1 i))))
           (rest fr)))]))

(define-special-form (let* x ce)
  (compile-let* (list-copy* (cadr x)) (cddr x) ce))

;; ---------------------------------------------------------------------------------------------
;; Non-local exits

(define-special-form (catch x ce)
  (define tag-c (compile-form (cadr x) ce))
  (define body (compile-body (cddr x) ce))
  (lambda (env)
    (define tag (tag-c env))
    (define saved (get-active-catches))
    (define depth (get-eval-depth))
    (with-handlers ([(lambda (e) (and (el-throw? e) (eq? (el-throw-tag e) tag)))
                     (lambda (e)
                       (set-active-catches! saved)
                       (set-eval-depth! depth)
                       (el-throw-value e))])
      (set-active-catches! (cons tag saved))
      (begin0 (body env)
              (set-active-catches! saved)))))

(define-special-form (unwind-protect x ce)
  (define body (compile-form (cadr x) ce))
  (define cleanup (compile-body (cddr x) ce))
  (lambda (env)
    (dynamic-wind void
                  (lambda () (body env))
                  (lambda () (cleanup env)))))

(define (condition-matches? spec sym)
  (define conds (let ([cs (el-get sym 'error-conditions)])
                  (if (pair? cs) cs (list sym 'error))))
  (cond [(eq? spec 't) #t]
        [(symbol? spec) (and (memq spec conds) #t)]
        [(pair? spec) (or (condition-matches? (car spec) sym)
                          (condition-matches? (cdr spec) sym))]
        [else #f]))

(define-special-form (condition-case x ce)
  (define var (cadr x))
  (define body (compile-form (caddr x) ce))
  (define handler-ce (if (null? var) ce (extend-frames ce (list var))))
  (define clauses (list-copy* (cdddr x)))
  (define success
    (let ([c (assq ':success clauses)])
      (and c (compile-body (cdr c) handler-ce))))
  (define handlers
    (for/list ([c (in-list clauses)] #:unless (eq? (car c) ':success))
      (cons (car c) (compile-body (cdr c) handler-ce))))
  (define (bind env v) (if (null? var) env (vector env v)))
  (lambda (env)
    (define saved (get-active-catches))
    (define depth (get-eval-depth))
    (define result
      (with-handlers ([exn:fail?
                       (lambda (e)
                         (define-values (sym data) (exn->condition e))
                         (define h (for/first ([h (in-list handlers)]
                                               #:when (condition-matches? (car h) sym))
                                     h))
                         (cond
                           [h (set-active-catches! saved)
                              (set-eval-depth! depth)
                              ((cdr h) (bind env (cons sym data)))]
                           [else (raise e)]))])
        (let ([v (body env)])
          (if success (success-value v) v))))
    (if (success-value? result)
        (success (bind env (success-value-v result)))
        result)))

;; Wraps the body's value so a :success handler runs outside the error handlers.
(struct success-value (v))

;; ---------------------------------------------------------------------------------------------
;; Definitions

(define-special-form (defvar x ce)
  (define sym (cadr x))
  (set-cell-special?! (sym-cell sym) #t)
  (cond
    [(null? (cddr x)) (const sym)]
    [else
     (define init (compile-form (caddr x) ce))
     (define c (sym-cell sym))
     (define doc (and (pair? (cdddr x)) (cadddr x)))
     (lambda (env)
       (when (eq? (cell-value c) unbound)
         (define v (init env))
         (check-owner-write! c v)
         (set-cell-value! c v))
       (when (string? doc) (el-put sym 'variable-documentation doc))
       sym)]))

(define-special-form (defconst x ce)
  (define sym (cadr x))
  (set-cell-special?! (sym-cell sym) #t)
  (define init (compile-form (caddr x) ce))
  (define c (sym-cell sym))
  (lambda (env)
    (define v (init env))
    (check-owner-write! c v)
    (set-cell-value! c v)
    sym))

(define (effect-from-decls decls)
  (define d (assq 'edom-effect (filter pair? decls)))
  (cond
    [(not d) #f]
    [(and (pair? (cdr d)) (api:effect-class? (cadr d))) (cadr d)]
    [else (signal 'error (list (format "Invalid edom-effect declaration: ~s" d)))]))

;; Arguments for an interactive call, from the function's `interactive` form.
(define (interactive-args inter)
  (define spec (if (pair? (cdr inter)) (cadr inter) '()))
  (cond
    [(null? spec) '()]
    [(string? spec)
     (append*
      (for/list ([line (in-list (regexp-split #rx"\n" (regexp-replace #rx"^[*@^]+" spec "")))]
                 #:unless (string=? line ""))
       (case (string-ref line 0)
         ;; The region as two arguments, the mark, and a nil argument.
         [(#\r) (list (funcall 'region-beginning) (funcall 'region-end))]
         [(#\m) (list (funcall 'mark))]
         [(#\i) (list '())]
         [else (list (interactive-code line))])))]
    [else (list-copy* (el-eval spec))]))

;; Codes that read input (s, n, b, f, ...) need a prompt elisp-lite does not have; an invoke
;; can pass the arguments instead (docs/design/decisions/elisp-lite.md C-14).
(define (interactive-code line)
       (case (string-ref line 0)
         [(#\p) (let ([v (cell-value (sym-cell 'current-prefix-arg))])
                  (cond [(exact-integer? v) v]
                        [(and (pair? v) (exact-integer? (car v))) (car v)]
                        [(eq? v '-) -1]
                        [else 1]))]
         [(#\P) (let ([v (cell-value (sym-cell 'current-prefix-arg))])
                  (if (eq? v unbound) '() v))]
         [(#\d) (add1 (api:buffer-point))]
         [else (signal 'edom-unsupported
                       (list 'call-interactively
                             (format "interactive code ~a reads input, which comes in round 4 of C-22" line)))]))

;; An argument from the runtime's invoke context (a protocol VALUE) as an Elisp value: #t and
;; #f become t and nil, strings become mutable, lists are converted element by element.
(define (invoke-arg->el v)
  (cond
    [(eq? v #t) 't]
    [(eq? v #f) '()]
    [(string? v) (string-copy v)]
    [(pair? v) (map invoke-arg->el v)]
    [else v]))

;; Run a registered command. Inside an invoke (api.rkt's `current-invoke-context`), the Elisp
;; variable `current-prefix-arg` is bound to the invoke's prefix argument (an integer, or nil)
;; for the duration of the command, and the invoke's args, if any, are the function's
;; arguments. Outside an invoke `current-prefix-arg` keeps the value Elisp code gave it.
;; With no arguments the command reads its own through its `interactive` form.
(define (run-command name explicit-args)
  ((unbox buffer-switch-hook))
  (define context (api:current-invoke-context))
  (define args
    (if (null? explicit-args)
        (map invoke-arg->el (api:invoke-context-args context))
        explicit-args))
  (define (run)
    (if (null? args)
        (call-interactively name)
        (call-marked-interactive (resolve-function name) args)))
  (if (eq? context api:no-invoke-context)
      (run)
      (call-with-dynamic-binding (sym-cell 'current-prefix-arg)
                                 (or (api:invoke-context-prefix-arg context) '())
                                 run)))

(define (call-interactively f)
  (define proc (resolve-function f))
  (define info (procedure-info proc))
  (define inter (and info (fn-info-interactive info)))
  (unless inter (wrong-type 'commandp f))
  (call-marked-interactive proc (interactive-args inter)))

(define-special-form (defun x ce)
  (define name (cadr x))
  (unless (symbol? name) (wrong-type 'symbolp name))
  (define-values (doc decls inter forms) (parse-body (cdddr x)))
  (define make (compile-lambda (caddr x) (cdddr x) ce name))
  (define file (current-load-file))
  (define line (hash-ref form-lines x #f))
  (define effect (effect-from-decls decls))
  (define c (sym-cell name))
  (lambda (env)
    (set-function! c (make env))
    (when file (el-put name 'edom-source (cons file (or line 1))))
    (when inter
      ((or (current-command-registrar) default-registrar)
       (symbol->string name)
       effect
       (or doc "")
       (if file (source-file-string file) "<eval>")
       (or line 1)
       ;; Explicit arguments are passed through; otherwise the arguments come from the
       ;; invoke context or, failing that, from the `interactive` form.
       (lambda args (run-command name args))))
    name))

;; Commands defined outside a package load: an undeclared effect class is `reversible`.
(define (default-registrar name effect doc file line proc)
  (api:register-command! name (or effect 'reversible) doc file line proc))

(define-special-form (defmacro x ce)
  (define name (cadr x))
  (define make (compile-lambda (caddr x) (cdddr x) ce name))
  (define c (sym-cell name))
  (lambda (env)
    (set-function! c (cons 'macro (make env)))
    name))

(define-special-form (interactive x ce) (const '()))

;; (cl-flet ((NAME ARGS . BODY) | (NAME EXPR) ...) . BODY): lexically scoped functions.
(define (compile-flet x ce recursive?)
  (define bindings (list-copy* (cadr x)))
  (define vars (map (lambda (b) (string->uninterned-symbol (format "~a-fn" (car b)))) bindings))
  (define fenv* (append (map (lambda (b v) (cons (car b) v)) bindings vars) (cenv-fenv ce)))
  (define inner (cenv (cenv-frames ce) fenv* (cenv-menv ce)))
  (define (function-form b)
    (if (and (pair? (cdr b)) (null? (cddr b)))
        (cadr b)
        (list 'function (list* 'lambda (cadr b) (cddr b)))))
  (if recursive?
      (compile-form
       (list* 'let vars
              (append (map (lambda (b v) (list 'setq v (function-form b))) bindings vars)
                      (cddr x)))
       inner)
      ;; Function bodies see the outer function environment, the body sees the new one.
      (let* ([inits (map (lambda (b) (compile-form (function-form b) ce)) bindings)]
             [body (compile-body (cddr x) (extend-frames inner vars))]
             [size (add1 (length vars))])
        (lambda (env)
          (define fr (make-vector size '()))
          (vector-set! fr 0 env)
          (for ([i (in-list inits)] [k (in-naturals 1)]) (vector-set! fr k (i env)))
          (body fr)))))

(define-special-form (cl-flet x ce) (compile-flet x ce #f))
(define-special-form (cl-labels x ce) (compile-flet x ce #t))

(define-special-form (cl-macrolet x ce)
  (define menv*
    (append (for/list ([b (in-list (list-copy* (cadr x)))])
              (cons (car b) ((compile-lambda (cadr b) (cddr b) empty-cenv) #f)))
            (cenv-menv ce)))
  (compile-body (cddr x) (cenv (cenv-frames ce) (cenv-fenv ce) menv*)))

;; ---------------------------------------------------------------------------------------------
;; Entry points

(define (el-macroexpand-1 form)
  (cond
    [(and (pair? form) (symbol? (car form)) (not (special-form? (car form))))
     (define f (function-cell-macro (car form)))
     (if f
         (values (expand-macro-call f form) #t)
         (values form #f))]
    [else (values form #f)]))

(define (el-macroexpand form)
  (let loop ([form form])
    (define-values (new changed?) (el-macroexpand-1 form))
    (if changed? (loop new) new)))

;; Expand every macro call in `form`, respecting the shape of special forms.
(define (el-macroexpand-all form)
  (define (all forms) (let loop ([f forms])
                        (if (pair? f) (cons (el-macroexpand-all (car f)) (loop (cdr f))) f)))
  (define x (el-macroexpand form))
  (cond
    [(not (pair? x)) x]
    [else
     (case (car x)
       [(quote) x]
       [(function)
        (if (and (pair? (cdr x)) (pair? (cadr x)) (eq? (car (cadr x)) 'lambda))
            (list 'function (list* 'lambda (cadr (cadr x)) (all (cddr (cadr x)))))
            x)]
       [(lambda) (list* 'lambda (cadr x) (all (cddr x)))]
       [(let let*)
        (list* (car x)
               (let loop ([bs (cadr x)])
                 (cond [(not (pair? bs)) bs]
                       [(pair? (car bs))
                        (cons (cons (caar bs) (all (cdar bs))) (loop (cdr bs)))]
                       [else (cons (car bs) (loop (cdr bs)))]))
               (all (cddr x)))]
       [(cond) (cons 'cond (let loop ([cs (cdr x)])
                             (if (pair? cs) (cons (all (car cs)) (loop (cdr cs))) cs)))]
       [(condition-case)
        (list* 'condition-case (cadr x) (el-macroexpand-all (caddr x))
               (let loop ([hs (cdddr x)])
                 (if (pair? hs)
                     (cons (cons (caar hs) (all (cdar hs))) (loop (cdr hs)))
                     hs)))]
       [(defun defmacro) (list* (car x) (cadr x) (caddr x) (all (cdddr x)))]
       [(cl-flet cl-labels cl-macrolet interactive) x]
       [else (cons (car x) (all (cdr x)))])]))

(define (el-eval form)
  ((compile-form form empty-cenv) #f))

;; Subforms of a top-level form that should themselves be treated as top-level forms.
(define (el-progn-forms form)
  (and (pair? form)
       (memq (car form) '(progn eval-when-compile eval-and-compile))
       (cdr form)))

;; Evaluate a top-level form. Macros are expanded first and `progn` bodies are evaluated one
;; form at a time, so a macro defined by one subform is visible to the next.
(define (el-eval-toplevel form)
  (define-values (expanded foreign) (toplevel-expand form))
  (if foreign
      ;; A guarded package's macro: its expansion is its code (SEC-0092), compiled and run
      ;; as it, still as a top-level form.
      (call-as-package (car foreign) (lambda () (el-eval-toplevel-expanded form (cdr foreign))))
      (el-eval-toplevel-expanded form expanded)))

;; `form` with its macros expanded at the top, up to one of a guarded package other than the
;; code running now: (values expanded #f), or (values form (package . expansion)).
(define (toplevel-expand form)
  (let loop ([x form])
    (define m (and (pair? x) (symbol? (car x)) (not (special-form? (car x)))
                   (function-cell-macro (car x))))
    (cond
      [(not m) (values x #f)]
      [(foreign-macro-principal m) => (lambda (p) (values x (cons p (expand-macro-call m x))))]
      [else (loop (expand-macro-call m x))])))

(define (el-eval-toplevel-expanded form expanded)
  (define line (and (pair? form) (hash-ref form-lines form #f)))
  ;; Keep the source line across expansion so `defun` can report it.
  (when (and line (pair? expanded) (not (hash-ref form-lines expanded #f)))
    (hash-set! form-lines expanded line))
  (cond
    [(el-progn-forms expanded)
     => (lambda (forms)
          (let loop ([forms forms] [result '()])
            (cond [(pair? forms)
                   (when (and line (pair? (car forms)) (not (hash-ref form-lines (car forms) #f)))
                     (hash-set! form-lines (car forms) line))
                   (loop (cdr forms) (el-eval-toplevel (car forms)))]
                  [else result])))]
    [else (el-eval expanded)]))
