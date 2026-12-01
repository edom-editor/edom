#lang racket/base
;; Primitives: types, symbols, numbers, hash tables, evaluation and control.

(require racket/math
         racket/port
         racket/list
         racket/string
         "core.rkt"
         "read.rkt"
         "print.rkt"
         "compile.rkt"
         (only-in "../runtime/package.rkt" call-as-package package-of-path package-holds-path?
                  principal-procedure add-result-checker!)
         (only-in file/md5 md5))

(provide (protect-out el-equal? features load-file! find-library message-log set-elisp-source-check!
         standard-output-port))

;; ---------------------------------------------------------------------------------------------
;; Equality and type predicates

(define (el-equal? a b) (equal? a b))

(defprim (eq a b) (bool (or (eq? a b) (and (fixnum? a) (eqv? a b)))))
(defprim (eql a b) (bool (eqv? a b)))
(defprim (equal a b) (bool (equal? a b)))
(defprim (null x) (bool (not (truthy? x))))
(defprim (not x) (bool (not (truthy? x))))
(defprim (consp x) (bool (pair? x)))
(defprim (atom x) (bool (not (pair? x))))
(defprim (listp x) (bool (or (pair? x) (null? x))))
(defprim (nlistp x) (bool (not (or (pair? x) (null? x)))))
(defprim (symbolp x) (bool (el-symbol? x)))
(defprim (keywordp x) (bool (keyword-symbol? x)))
(defprim (booleanp x) (bool (or (null? x) (eq? x 't))))
(defprim (stringp x) (bool (string? x)))
(defprim (string-or-null-p x) (bool (or (string? x) (null? x))))
(defprim (char-or-string-p x) (bool (or (string? x) (char-code? x))))
(defprim (numberp x) (bool (el-number? x)))
(defprim (number-or-marker-p x) (bool (or (el-number? x) (el-marker? x))))
(defprim (integer-or-marker-p x) (bool (or (exact-integer? x) (el-marker? x))))
(defprim (integerp x) (bool (exact-integer? x)))
(define (el-fixnum? x) (and (exact-integer? x) (<= (- (expt 2 61)) x (sub1 (expt 2 61)))))
(defprim (fixnump x) (bool (el-fixnum? x)))
(defprim (bignump x) (bool (and (exact-integer? x) (not (el-fixnum? x)))))
(defprim (floatp x) (bool (flonum? x)))
(defprim (natnump x) (bool (exact-nonnegative-integer? x)))
(defprim (wholenump x) (bool (exact-nonnegative-integer? x)))
(defprim (characterp x . _) (bool (char-code? x)))
(defprim (vectorp x) (bool (vector? x)))
(defprim (recordp x) (bool (el-record? x)))
(defprim (record type . slots) (el-record (list->vector (cons type slots))))
(defprim (make-record type n init)
  (define v (make-vector (add1 n) init))
  (vector-set! v 0 type)
  (el-record v))
(defprim (bool-vector-p x) '())
(defprim (char-table-p x) '())
(defprim (arrayp x) (bool (or (vector? x) (string? x))))
(defprim (sequencep x) (bool (or (vector? x) (string? x) (pair? x) (null? x))))
(defprim (hash-table-p x) (bool (hash? x)))
;; A function made by Elisp code (`lambda', `defun'), which elisp-lite never byte-compiles,
;; against a primitive (a "subr"). Closures the compiler makes are named after compile.rkt.
(define (elisp-closure? x)
  (and (procedure? x)
       (or (and (procedure-info x) #t)
           (regexp-match? #rx"compile[.]rkt" (format "~a" (or (object-name x) ""))))))
(defprim (subrp x) (bool (and (procedure? x) (not (elisp-closure? x)))))
(defprim (byte-code-function-p x) '())
(defprim (compiled-function-p x) (bool (and (procedure? x) (not (elisp-closure? x)))))
(defprim (closurep x) (bool (elisp-closure? x)))
(defprim (interpreted-function-p x) (bool (elisp-closure? x)))
(defprim (subr-primitive-p x) (bool (and (procedure? x) (not (elisp-closure? x)))))
(defprim (primitive-function-p x) (bool (and (procedure? x) (not (elisp-closure? x)))))
(defprim (native-comp-function-p x) '())
(defprim (native-comp-available-p) '())

(define (el-number? x) (or (exact-integer? x) (flonum? x)))
(define (char-code? x) (and (exact-integer? x) (<= 0 x #x3FFFFF)))

(define (function-value? x)
  (cond [(procedure? x) #t]
        [(null? x) #f]
        [(symbol? x) (let ([f (indirect-function x)]) (and (not (eq? f unbound)) (function-value? f)))]
        [(pair? x) (eq? (car x) 'lambda)]
        [else #f]))
(defprim (functionp x) (bool (function-value? x)))

(defprim (type-of x)
  (cond [(null? x) 'symbol]
        [(symbol? x) 'symbol]
        [(exact-integer? x) 'integer]
        [(flonum? x) 'float]
        [(string? x) 'string]
        [(pair? x) 'cons]
        [(vector? x) 'vector]
        [(el-record? x)
         (define t (vector-ref (el-record-slots x) 0))
         (if (and (el-record? t) (> (vector-length (el-record-slots t)) 1))
             (vector-ref (el-record-slots t) 1)
             t)]
        [(hash? x) 'hash-table]
        [(procedure? x) (if (procedure-info x) 'interpreted-function 'subr)]
        [else 'racket-object]))

(define (typep v type)
  (cond
    [(pair? type)
     (case (car type)
       [(or) (ormap (lambda (t) (typep v t)) (list-copy* (cdr type)))]
       [(and) (andmap (lambda (t) (typep v t)) (list-copy* (cdr type)))]
       [(not) (not (typep v (cadr type)))]
       [(member) (and (member v (list-copy* (cdr type))) #t)]
       [(eql) (eqv? v (cadr type))]
       [(satisfies) (truthy? (funcall (cadr type) v))]
       [(integer float number real)
        (and (typep v (car type))
             (let ([lo (if (pair? (cdr type)) (cadr type) '*)]
                   [hi (if (and (pair? (cdr type)) (pair? (cddr type))) (caddr type) '*)])
               (and (or (eq? lo '*) (>= v lo)) (or (eq? hi '*) (<= v hi)))))]
       [else
        (define handler (el-get (car type) 'cl-deftype-handler))
        (if (null? handler)
            (signal 'error (list (format "Unknown type ~s" type)))
            (typep v (el-apply handler (cdr type))))])]
    [else
     (case type
       [(t) #t]
       [(null) (null? v)]
       [(()) #f]
       [(atom) (not (pair? v))]
       [(real number) (el-number? v)]
       [(float) (flonum? v)]
       [(integer fixnum) (exact-integer? v)]
       [(natnum) (exact-nonnegative-integer? v)]
       [(character) (char-code? v)]
       [(string) (string? v)]
       [(symbol) (el-symbol? v)]
       [(keyword) (keyword-symbol? v)]
       [(cons) (pair? v)]
       [(list) (or (pair? v) (null? v))]
       [(vector) (vector? v)]
       [(array) (or (vector? v) (string? v))]
       [(sequence) (or (vector? v) (string? v) (pair? v) (null? v))]
       [(hash-table) (hash? v)]
       [(function) (function-value? v)]
       [(boolean) (or (null? v) (eq? v 't))]
       [(record) (el-record? v)]
       [(vector-or-record) (or (vector? v) (el-record? v))]
       [else
        (define satisfies (el-get type 'cl-deftype-satisfies))
        (define handler (el-get type 'cl-deftype-handler))
        (define pred
          (let ([a (string->symbol (format "~ap" type))]
                [b (string->symbol (format "~a-p" type))])
            (cond [(not (null? satisfies)) satisfies]
                  [(not (null? handler)) #f]
                  [(not (eq? (indirect-function a) unbound)) a]
                  [(not (eq? (indirect-function b) unbound)) b]
                  [else (signal 'error (list (format "Unknown type ~s" type)))])))
        (if pred
            (truthy? (funcall pred v))
            (typep v (funcall handler)))])]))
(defprim (cl-typep v type) (bool (typep v type)))

;; ---------------------------------------------------------------------------------------------
;; Symbols

(define gensym-counter 0)

(defprims
  [symbol-name el-symbol-name]
  [bare-symbol (lambda (s) s)]
  [symbol-value el-symbol-value]
  [default-value el-symbol-value]
  [set el-set]
  [set-default el-set]
  [get (lambda (s p) (if (el-symbol? s) (for-caller (el-get s p)) (wrong-type 'symbolp s)))]
  [put (lambda (s p v) (if (el-symbol? s) (guarded-put s p v) (wrong-type 'symbolp s)))])

;; What guarded code gets of a symbol's properties: a copy of their list structure, so that
;; changing it changes only the copy (SEC-0092).
(define (for-caller v)
  (if (and (guarded-principal) (or (pair? v) (vector? v) (string? v))) (copy-data v) v))

;; Properties the runtime turns into code the caller then runs: a guarded package may not
;; put them on a symbol whose function the owner defined (SEC-0092).
(define code-properties
  '(compiler-macro pcase-macroexpander cl-deftype-handler cl-deftype-satisfies
    edom--advice edom--advice-original custom-set custom-get gv-expander gv-setter
    byte-optimizer side-effect-free))

(define (check-guarded-plist! s prop)
  (define p (guarded-principal))
  (when (and p (symbol? s))
    (define c (sym-cell s))
    (when (and (or (not prop) (memq prop code-properties))
               (not (may-set-function? c)))
      (signal 'error (list (format "~a may not set ~a of ~a, which the owner defined"
                                   p (if prop prop "the property list") s))))))

;; `put` as the code running now: a function a guarded package puts is its own (a lambda
;; list is compiled now, as it, not later by whoever calls it).
(define (guarded-put s prop v)
  (check-guarded-plist! s prop)
  (define p (guarded-principal))
  (claim-lambdas! v)
  (el-put s prop (if (and p (or (procedure? v) (and (pair? v) (eq? (car v) 'lambda))))
                     (principal-function p v)
                     v)))

;; Obarrays (manual, "Creating Symbols"). The standard one, the value of `obarray', is
;; Racket's symbol table: its symbols are those with a cell or that the reader or `intern'
;; made. Another obarray (from `obarray-make', or a vector, the old way to make one) holds
;; symbols of its own, uninterned as far as Racket knows.
(struct el-obarray (table))
(define standard-obarray (el-obarray #f))
(defvar! 'obarray standard-obarray)
(define vector-obarrays (make-weak-hasheq))  ; vector -> its table
(define (obarray-table ob)
  (cond [(or (null? ob) (eq? ob standard-obarray)) #f]
        [(el-obarray? ob) (el-obarray-table ob)]
        [(vector? ob) (or (hash-ref vector-obarrays ob #f)
                          (let ([h (make-hash)]) (hash-set! vector-obarrays ob h) h))]
        [else (wrong-type 'obarrayp ob)]))
(defprim (obarray-make [_size '()]) (el-obarray (make-hash)))
(defprim (obarrayp x) (bool (el-obarray? x)))
(defprim (obarray-clear ob) (let ([t (obarray-table ob)]) (when t (hash-clear! t))) '())
(defprim (intern name [ob '()])
  (unless (string? name) (wrong-type 'stringp name))
  (define t (obarray-table ob))
  (if t
      (or (hash-ref t name #f)
          (let ([s (if (string=? name "nil") '() (string->uninterned-symbol name))])
            (hash-set! t (string->immutable-string name) s)
            s))
      (el-intern name)))
(defprim (intern-soft name [ob '()])
  (define t (obarray-table ob))
  (cond [t (cond [(string? name) (hash-ref t name '())]
                 [(el-symbol? name)
                  (define found (hash-ref t (el-symbol-name name) #f))
                  (if (eq? found name) name '())]
                 [else (wrong-type 'stringp name)])]
        [(string? name)
         (define s (if (string=? name "nil") '() (string->symbol name)))
         (if (or (null? s) (hash-ref cells s #f) (hash-ref known-symbols s #f)) s '())]
        [(and (symbol? name) (not (symbol-interned? name))) '()]
        [else name]))
(defprim (unintern name [ob '()])
  (define t (obarray-table ob))
  (define key (if (string? name) name (el-symbol-name name)))
  (cond [t (cond [(and (hash-ref t key #f) (or (string? name) (eq? (hash-ref t key) name)))
                  (hash-remove! t key) 't]
                 [else '()])]
        [else
         (define s (string->symbol key))
         (cond [(hash-ref known-symbols s #f) (hash-remove! known-symbols s) 't]
               [else '()])]))
(defprim (mapatoms f [ob '()])
  (define t (obarray-table ob))
  (if t
      (for ([s (in-list (hash-values t))]) (funcall f s))
      (for ([s (in-list (hash-keys cells))] #:when (and (symbol? s) (symbol-interned? s)))
        (funcall f s)))
  '())
(defprim (make-symbol name)
  (unless (string? name) (wrong-type 'stringp name))
  (string->uninterned-symbol name))
(define (el-gensym [prefix "g"])
  (set! gensym-counter (add1 gensym-counter))
  (string->uninterned-symbol (format "~a~a" (if (string? prefix) prefix "g") gensym-counter)))
(defprims [gensym el-gensym] [cl-gensym el-gensym])
(defprim (cl-gentemp . _) (el-gensym "T"))

(defprim (symbol-function s)
  (unless (el-symbol? s) (wrong-type 'symbolp s))
  (cond
    [(null? s) '()]
    [else
     (define f (cell-function-for-caller (sym-cell s)))
     ;; An empty cell falls back to the export registry (decision 0184).
     (if (null? f) (or (registry-fallback s) '()) f)]))
(defprim (indirect-function f . _)
  (define v (indirect-function f))
  (if (eq? v unbound) '() (for-caller (function-data v))))
(defprim (fboundp s)
  (unless (el-symbol? s) (wrong-type 'symbolp s))
  (bool (and (symbol? s)
             (or (not (null? (cell-function (sym-cell s))))
                 (registry-fallback s)))))
(defprim (boundp s)
  (unless (el-symbol? s) (wrong-type 'symbolp s))
  (bool (not (eq? (cell-value (sym-cell s)) unbound))))
(defprim (default-boundp s) (bool (not (eq? (cell-value (sym-cell s)) unbound))))
;; Making S's function a chain of aliases that leads back to S is an error.
(define (check-alias-cycle! s f)
  (let loop ([g f] [n 0])
    (when (and (symbol? g) (not (null? g)) (< n 200))
      (when (eq? g s) (signal 'cyclic-function-indirection (list s)))
      (loop (cell-function (sym-cell g)) (add1 n)))))
(defprim (fset s f)
  (unless (symbol? s) (if (null? s) (signal 'setting-constant (list s)) (wrong-type 'symbolp s)))
  (check-alias-cycle! s f)
  (set-function! (sym-cell s) f)
  f)
(defprim (defalias s f [doc '()])
  (unless (symbol? s) (wrong-type 'symbolp s))
  (check-alias-cycle! s f)
  (set-function! (sym-cell s) f)
  s)
(defprim (fmakunbound s) (set-function! (sym-cell s) '()) s)
(defprim (makunbound s)
  (define c (sym-cell s))
  (check-owner-write! c)
  (set-cell-value! c unbound)
  s)
(defprim (symbol-plist s) (for-caller (cell-plist (sym-cell s))))
(defprim (setplist s p)
  (check-guarded-plist! s #f)
  (set-cell-plist! (sym-cell s) p)
  p)
(defprim (function-get f prop . _)
  (let loop ([f f] [n 0])
    (cond [(and (symbol? f) (< n 100))
           (define v (el-get f prop))
           (if (null? v)
               (let ([next (cell-function (sym-cell f))])
                 (if (symbol? next) (loop next (add1 n)) '()))
               (for-caller v))]
          [else '()])))
(defprim (function-put f prop v) (guarded-put f prop v))
(defprim (special-variable-p s) (bool (cell-special? (sym-cell s))))
(defprim (macrop x)
  (define f (if (symbol? x) (indirect-function x) x))
  (bool (macro-object? f)))
(defprim (special-form-p x)
  (bool (and (symbol? x) (special-form? x))))
(defprim (commandp f . _)
  (bool (and (function-value? f)
             (let ([info (procedure-info (resolve-function f))])
               (and info (fn-info-interactive info) #t)))))
(defprim (interactive-form f)
  ;; A copy: `call-interactively` evaluates the function's own form, which the caller must
  ;; not be able to change (SEC-0092).
  (define info (and (function-value? f) (procedure-info (resolve-function f))))
  (or (and info (copy-data (fn-info-interactive info))) '()))
(defprim (documentation f . _)
  (define info (and (function-value? f) (procedure-info (resolve-function f))))
  (if info (fn-info-doc info) '()))
(defprim (func-arity f)
  (define a (procedure-arity (resolve-function f)))
  (let conv ([a a])
    (cond [(exact-integer? a) (cons a a)]
          [(arity-at-least? a) (cons (arity-at-least-value a) 'many)]
          [(pair? a)
           (define cs (map conv a))
           (cons (apply min (map car cs))
                 (if (memq 'many (map cdr cs)) 'many (apply max (map cdr cs))))]
          [else (cons 0 'many)])))
(defprim (make-obsolete . _) '())
(defprim (make-obsolete-variable . _) '())
(defprim (defvaralias new base . _)
  ;; No aliasing of cells; the new name gets the base's current value.
  (defvar! new (let ([v (cell-value (sym-cell base))]) (if (eq? v unbound) '() v)))
  base)
(defprim (internal-make-var-non-special s) (set-cell-special?! (sym-cell s) #f) '())

;; ---------------------------------------------------------------------------------------------
;; Evaluation and control

(defprims
  [funcall funcall]
  [identity (lambda (x) x)]
  [ignore (lambda _ '())]
  [always (lambda _ 't)]
  [call-interactively (lambda (f . _) (call-interactively f))])

(defprim (apply f . args)
  (cond
    [(null? args) (el-apply (car f) (cdr f))]
    [else
     (define spread
       (let loop ([args args])
         (if (null? (cdr args))
             (list-copy* (car args))
             (cons (car args) (loop (cdr args))))))
     (apply (resolve-function f) spread)]))

(defprim (funcall-interactively f . args) (call-marked-interactive (resolve-function f) args))
;; KIND `interactive' also asks that Emacs not be running in batch (`noninteractive').
(defprim (called-interactively-p [kind '()])
  (bool (and (interactive-body?)
             (or (not (eq? kind 'interactive))
                 (not (truthy? (cell-value (sym-cell 'noninteractive))))))))
;; The raw prefix argument as a number: nil is 1, `-` is -1, (N) is N.
(defprim (prefix-numeric-value raw)
  (cond
    [(null? raw) 1]
    [(exact-integer? raw) raw]
    [(eq? raw '-) -1]
    [(and (pair? raw) (exact-integer? (car raw))) (car raw)]
    [else (wrong-type 'integerp raw)]))
(defprim (eval form . _) (el-eval form))
(defprim (macroexpand form . _) (el-macroexpand form))
(defprim (macroexpand-1 form . _) (let-values ([(v _) (el-macroexpand-1 form)]) v))
(defprim (macroexpand-all form . _) (el-macroexpand-all form))
(defprim (macroexp-progn forms) (if (and (pair? forms) (null? (cdr forms))) (car forms) (cons 'progn forms)))
(defprim (macroexp-quote v) (list 'quote v))

(defprim (throw tag value)
  (if (memq tag (get-active-catches))
      (raise (el-throw tag value))
      (signal 'no-catch (list tag value))))

(defprim (signal sym data)
  ;; (signal nil ERR) re-signals a whole error object.
  (if (and (null? sym) (pair? data))
      (signal (car data) (cdr data))
      (signal sym data)))

(defprim (error fmt . args)
  (signal 'error (list (if (string? fmt) (el-format fmt args) (princ-to-string fmt)))))
(defprim (user-error fmt . args)
  (signal 'user-error (list (el-format fmt args))))
(defprim (define-error name message [parents 'error])
  (define-error! name message (if (null? parents) 'error parents))
  name)
(defprim (error-message-string err)
  (if (pair? err)
      (error-message-string (car err) (cdr err))
      (princ-to-string err)))

;; Features and loading.
(define features '(cl-lib cl-macs cl-seq cl-extra subr-x ert gv pcase macroexp cl nadvice inline
                          seq rx time-date pp elisp-lite emacs ring easy-mmode derived let-alist))
(defvar! 'features features)
(defvar! 'load-path '())
(defvar! 'load-file-name '())
(defvar! 'load-in-progress '())
(defvar! 'lexical-binding 't)

(define (current-features) (cell-value (sym-cell 'features)))

(defprim (featurep f [subfeature '()])
  (bool (and (memq f (list-copy* (current-features)))
             (or (null? subfeature)
                 (member subfeature (list-copy* (el-get f 'subfeatures)))))))

;; After-load (manual, "Hooks for Loading"). `after-load-alist' holds (KEY FUNCTION...): KEY
;; is a feature, run when a file provides it (at the end of that file, or at once when
;; `provide' is called outside a load), or a regexp, run at the end of every load of a file
;; whose absolute name it matches. FUNCTIONs run in the order they were added, each time.
(defvar! 'after-load-alist '())
(defvar! 'after-load-functions '())
(defvar! 'load-history '())
(define loading-provided (make-parameter #f))   ; a box of the features this load provided

(define (after-load-functions-for key)
  (define e (assoc key (list-copy* (el-symbol-value 'after-load-alist))))
  (if e (list-copy* (cdr e)) '()))

(define (run-after-load-for-feature! f)
  (for ([fn (in-list (after-load-functions-for f))]) (funcall fn)))

(define (feature-provided! f)
  (define b (loading-provided))
  (if b
      (unless (memq f (unbox b)) (set-box! b (cons f (unbox b))))
      (run-after-load-for-feature! f)))

;; Who provided each feature (spec/lisp/elisp-lite.md#R116): the guarded principal whose code
;; ran `provide`, or #f for the owner's code and edom's.
(define feature-providers (make-hasheq))

;; Whether principal `p` (#f: the owner) is the one a feature `f` is the name of: its package
;; or main file is called so (`dash` from the package `dash` or `.../dash.el`).
(define (named-for? p f)
  (and (string? p)
       (let* ([name (symbol->string f)]
              [base (regexp-replace #rx"[.](el|rkt)$"
                                    (let ([parts (regexp-split #rx"/" p)]) (last parts))
                                    "")])
         (or (equal? p name) (equal? base name)))))

;; Whether the code running now may take `f` as provided without loading it: the owner's
;; provided it, or the requiring principal itself, or the principal it is the name of.
(define (feature-satisfies? f)
  (define provider (hash-ref feature-providers f #f))
  (or (not provider)
      (equal? provider (guarded-principal))
      (named-for? provider f)))

(defprim (provide f [subfeatures '()])
  (define me (guarded-principal))
  (define known? (memq f (list-copy* (current-features))))
  ;; A feature another guarded package provided first is taken back by the owner's code, or
  ;; by the package it is the name of, when they provide it (R116).
  (define takes-over? (and known?
                           (hash-ref feature-providers f #f)
                           (not (equal? (hash-ref feature-providers f #f) me))
                           (or (not me) (named-for? me f))))
  (define new? (or (not known?) takes-over?))
  (when (or (not known?) takes-over?)
    (hash-set! feature-providers f me))
  (when (not known?)
    (set-cell-value! (sym-cell 'features) (cons f (current-features))))
  (when (pair? subfeatures) (el-put f 'subfeatures subfeatures))
  (when (or new? (loading-provided)) (feature-provided! f))
  f)

;; At the end of loading `path`: record it in `load-history', run what waits on the features
;; it provided and on its name, then `after-load-functions'.
(define (after-load! path provided)
  (define file (path->string (path->complete-path path)))
  (el-set 'load-history
          (cons (cons file (for/list ([f (in-list (reverse provided))]) (cons 'provide f)))
                (filter (lambda (e) (not (and (pair? e) (equal? (car e) file))))
                        (list-copy* (el-symbol-value 'load-history)))))
  (for ([f (in-list (reverse provided))]) (run-after-load-for-feature! f))
  (for ([e (in-list (list-copy* (el-symbol-value 'after-load-alist)))]
        #:when (and (pair? e) (string? (car e))
                    (truthy? (funcall 'string-match-p (car e) file))))
    (for ([fn (in-list (list-copy* (cdr e)))]) (funcall fn)))
  ;; (Not while the prelude, which comes before lib/hooks.el, loads.)
  (unless (null? (cell-function (sym-cell 'run-hook-with-args)))
    (funcall 'run-hook-with-args 'after-load-functions file)))

;; The regexp `eval-after-load' matches a file name by: FILE, absolute or not, with or
;; without an extension.
(define (load-history-regexp file)
  (string-append (if (absolute-path? file) "\\`" "\\(\\`\\|/\\)")
                 (funcall 'regexp-quote file)
                 (if (regexp-match? #rx"[.]el$" file) "" "\\(\\.el\\)?")
                 "\\'"))

(define (library-loaded? file)
  (define rx (load-history-regexp file))
  (for/or ([e (in-list (list-copy* (el-symbol-value 'load-history)))])
    (and (pair? e) (string? (car e)) (truthy? (funcall 'string-match-p rx (car e))))))

;; What guarded packages return to other code is looked through for lambda lists too.
(add-result-checker! claim-lambdas!)

;; ---------------------------------------------------------------------------------------------
;; Hook entries and who added them (SEC-0105)
;;
;; A function named by a symbol runs as whoever defined it, but a guarded package that adds
;; one of the owner's functions to a hook would have the owner's code call it with the
;; hook's arguments, as the owner: `delete-file' in `after-load-functions'. So `add-hook'
;; records which guarded package added a symbol, and the hook runs it as that package. The
;; owner adding it again, or anyone removing it, forgets the record. Lambda lists and
;; closures carry their package themselves.

(define hook-entries (make-hasheq))          ; hook -> (hasheq function-symbol -> package)
(define hook-entry-procedures (make-hash))   ; (package . symbol) -> procedure

(defprim (edom--hook-entry-added hook f)
  (when (and (symbol? hook) (symbol? f))
    (define p (guarded-principal))
    (cond [p (hash-set! (hash-ref! hook-entries hook make-hasheq) f p)]
          [(hash-ref hook-entries hook #f) => (lambda (h) (hash-remove! h f))]))
  '())

(defprim (edom--hook-entry-removed hook f)
  (define h (and (symbol? hook) (hash-ref hook-entries hook #f)))
  (when h (hash-remove! h f))
  '())

;; What to call for function `f` of `hook`: `f`, or a procedure that calls it as the
;; guarded package that added it.
(defprim (edom--hook-entry hook f)
  (define h (and (symbol? f) (symbol? hook) (hash-ref hook-entries hook #f)))
  (define p (and h (hash-ref h f #f)))
  (if (and p (not (equal? p (guarded-principal))))
      (hash-ref! hook-entry-procedures (cons p f)
                 (lambda () (principal-procedure p (lambda args (apply funcall f args)))))
      f))

(defprim (eval-after-load file form)
  (define fn (if (or (procedure? form) (and (pair? form) (memq (car form) '(lambda closure)))
                     (and (symbol? form) (not (null? form)) (truthy? (funcall 'fboundp form))))
                 form
                 ;; A form a guarded package gave is its code, whoever loads the file
                 ;; (SEC-0105).
                 (let ([p (guarded-principal)] [run (lambda () (el-eval form))])
                   (if p (principal-procedure p run) run))))
  (define key (cond [(symbol? file) file]
                    [(string? file) (load-history-regexp file)]
                    [else (wrong-type 'stringp file)]))
  (define alist (list-copy* (el-symbol-value 'after-load-alist)))
  (define e (assoc key alist))
  (if e
      (unless (member fn (list-copy* (cdr e)))
        (setcdr! e (append (list-copy* (cdr e)) (list fn))))
      (el-set 'after-load-alist (cons (list key fn) alist)))
  (when (if (symbol? file) (memq file (list-copy* (current-features))) (library-loaded? file))
    (funcall fn))
  '())

(define (find-library name)
  (for/or ([dir (in-list (list-copy* (cell-value (sym-cell 'load-path))))])
    (and (string? dir)
         (for/or ([suffix (in-list '(".el" ""))])
           (define p (build-path dir (string-append name suffix)))
           (and (file-exists? p) (path->string p))))))

;; What checks each file as it is read, before anything of it runs: the runtime's check of
;; a package use-package fetched against the digests the owner trusted (decision 0084).
;; Called with the path and the bytes read; it raises to refuse the file.
(define elisp-source-check #f)
(define (set-elisp-source-check! check) (set! elisp-source-check check))

;; Load a file of Elisp source. A file in a guarded package's directory is loaded as that
;; package, whoever asks (SEC-0092): the package can write there, so what is there is its code.
(define (load-file! path)
  (define me (guarded-principal))
  (define p (and (not (and me (package-holds-path? me path))) (package-of-path path)))
  (if p
      (call-as-package p (lambda () (load-file-here! path)))
      (load-file-here! path)))

(define (load-file-here! path)
  (define bytes
    (with-handlers ([exn:fail:filesystem?
                     (lambda (e) (signal 'file-missing (list "Cannot open load file" path)))])
      (call-with-input-file path
        port->bytes)))
  ;; The text checked is the text evaluated: read once.
  (when elisp-source-check (elisp-source-check path bytes))
  (define text (bytes->string/utf-8 bytes #\uFFFD))
  (define forms (parameterize ([current-shorthands (file-shorthands text)]) (el-read-all text)))
  ((current-load-recorder) path)
  (define provided (box '()))
  (parameterize ([current-load-file path] [loading-provided provided])
    (with-dynamic ([(sym-cell 'load-file-name) path]
                   [(sym-cell 'load-in-progress) 't])
      (for ([form (in-list forms)])
        (el-eval-toplevel form))))
  (after-load! path (unbox provided))
  't)

;; A relative FILE is looked for in `load-path`, then beside the file being loaded, never in
;; the runtime's current directory: no one approved what is there (spec/security/
;; principals.md#R93). Emacs looks in `load-path` only; the second place finds what it
;; would not find at all.
(defprim (load file [noerror '()] . _)
  (define (beside-loading)
    (define loading (current-load-file))
    (and (string? loading) (not (absolute-path? file))
         (let-values ([(dir _name _d?) (split-path loading)])
           (and (path? dir)
                (for/or ([suffix (in-list '(".el" ""))])
                  (define p (build-path dir (string-append file suffix)))
                  (and (file-exists? p) (path->string p)))))))
  (define path
    (cond [(and (absolute-path? file) (file-exists? file)) file]
          [(and (absolute-path? file) (file-exists? (string-append file ".el")))
           (string-append file ".el")]
          [(absolute-path? file) #f]
          [else (or (find-library file) (beside-loading))]))
  (cond [path (load-file! path)]
        [(truthy? noerror) '()]
        [else (signal 'file-missing (list "Cannot open load file" "No such file or directory" file))]))

(defprim (require feature [filename '()] [noerror '()])
  (cond
    ;; Provided already, by a principal whose feature it may take (R116); one a guarded
    ;; package provided under another's name is loaded instead.
    [(and (memq feature (list-copy* (current-features))) (feature-satisfies? feature)) feature]
    [(hash-ref lazy-features feature #f)
     => (lambda (setup)
          (setup)
          (unless (memq feature (list-copy* (current-features)))
            (set-cell-value! (sym-cell 'features) (cons feature (current-features)))
            (feature-provided! feature))
          feature)]
    [else
     (define name (if (string? filename) filename (el-symbol-name feature)))
     (define path (find-library name))
     (cond
       [path
        (load-file! path)
        (unless (memq feature (list-copy* (current-features)))
          (signal 'error (list (format "Loading file ~a failed to provide feature `~a'" path feature))))
        feature]
       [(truthy? noerror) '()]
       [else (signal 'file-missing
                     (list "Cannot open load file" "No such file or directory" name))])]))

;; (autoload FUNCTION FILE ...): FUNCTION, if undefined, becomes a stub that loads FILE
;; and calls the definition FILE gave it (manual, "Autoload").
(defprim (autoload fn file . _)
  (define c (sym-cell fn))
  (cond
    [(and (not (eq? (cell-function c) unbound)) (not (null? (cell-function c)))) '()]
    [else
     (define (stub . args)
       (funcall 'load file '() 't)
       (define f (cell-function c))
       (when (eq? f stub)
         (signal 'error (list (format "Autoloading file ~a failed to define function ~a" file fn))))
       (apply funcall fn args))
     (set-function! c stub)
     (el-put fn 'autoload (list file))
     't]))
(defprim (autoloadp x) (bool (and (symbol? x) (not (null? (el-get x 'autoload))))))

;; Hooks are lib/hooks.el.

;; Output. `message` text is recorded in a log and written to the current error port.
(define message-log (box '()))
(define standard-output-port (make-parameter #f))

(defprim (format fmt . args) (el-format fmt args))
(defprim (format-message fmt . args) (el-format fmt args))
(defprim (message fmt . args)
  (cond [(null? fmt) '()]
        [else
         (define s (el-format fmt args))
         (set-box! message-log (cons s (unbox message-log)))
         (when (truthy? (cell-value (sym-cell 'edom-message-echo)))
           (write-string s (current-error-port))
           (newline (current-error-port)))
         s]))
(defvar! 'edom-message-echo '())

(define (out-port) (or (standard-output-port) (current-output-port)))
(defprim (prin1 v . _) (el-print v (out-port) #t) v)
(defprim (princ v . _) (el-print v (out-port) #f) v)
(defprim (print v . _)
  (newline (out-port)) (el-print v (out-port) #t) (newline (out-port)) v)
(defprim (terpri . _) (newline (out-port)) 't)
(defprim (write-char c . _) (write-char (integer->char c) (out-port)) c)
(defprim (prin1-to-string v [noescape '()] . _)
  (if (truthy? noescape) (princ-to-string v) (prin1-to-string v)))
(defprim (edom--with-output-to-string thunk)
  (define out (open-output-string))
  (parameterize ([standard-output-port out]) (funcall thunk))
  (get-output-string out))

(defprim (read-from-string str [start '()] . _)
  (unless (string? str) (wrong-type 'stringp str))
  (define-values (v end) (el-read-from-string str (if (null? start) 0 start)))
  (cons v end))
(defprim (read [stream '()])
  (cond [(string? stream) (let-values ([(v end) (el-read-from-string stream 0)]) v)]
        [else (signal 'edom-unsupported
                      (list 'read "reading from a buffer, marker or function stream comes in round 2 of C-22"))]))

;; The environment (manual, "System Environment"): `process-environment' holds VAR=VALUE
;; strings, read by getenv and changed by setenv, and is what programs started get.
(defvar! 'process-environment
  (for/list ([n (in-list (environment-variables-names (current-environment-variables)))])
    (string-append (bytes->string/utf-8 n #\?) "="
                   (bytes->string/utf-8 (or (environment-variables-ref (current-environment-variables) n) #"") #\?))))
(defvar! 'initial-environment (cell-value (sym-cell 'process-environment)))
(defvar! 'exec-path
  (append (map (lambda (d) (if (string=? d "") "." d))
               (string-split (or (getenv "PATH") "") ":"))
          '()))
(defvar! 'shell-file-name (or (getenv "SHELL") "/bin/sh"))
(defvar! 'file-name-handler-alist '())
;; What decides which files run as the owner, which programs run, and the environment's
;; secrets are the owner's (SEC-0092).
(for ([s (in-list '(load-path features exec-path shell-file-name file-name-handler-alist
                    ;; Which files' contents may run as code (SEC-0105).
                    trusted-content untrusted-content
                    ;; The bound on nesting (R105), and the places the owner's code writes
                    ;; and loads from (R110).
                    max-lisp-eval-depth user-emacs-directory temporary-file-directory
                    custom-file auto-save-list-file-prefix backup-directory-alist
                    auto-save-file-name-transforms))])
  (owner-only! s 'copy))
(for ([s (in-list '(process-environment initial-environment))])
  (owner-only! s 'refuse))
(defprim (getenv name [_frame '()])
  (unless (string? name) (wrong-type 'stringp name))
  (if (guarded-principal)
      ;; Guarded code sees the environment its guard gives it (runtime/package.rkt).
      (or (getenv name) '())
      (owner-getenv name)))
(define (owner-getenv name)
  (define prefix (string-append name "="))
  (or (for/first ([e (in-list (list-copy* (el-symbol-value 'process-environment)))]
                  #:when (and (string? e)
                              (or (equal? e name)
                                  (and (>= (string-length e) (string-length prefix))
                                       (string=? (substring e 0 (string-length prefix)) prefix)))))
        (if (equal? e name) '() (substring e (string-length prefix))))
      '()))
(defprim (setenv name [value '()] [_substitute '()])
  (define prefix (string-append name "="))
  (define rest (filter (lambda (e) (not (and (string? e)
                                             (or (equal? e name)
                                                 (and (>= (string-length e) (string-length prefix))
                                                      (string=? (substring e 0 (string-length prefix)) prefix))))))
                       (list-copy* (el-symbol-value 'process-environment))))
  (el-set 'process-environment (if (null? value) rest (cons (string-append prefix value) rest)))
  ;; Local time follows TZ (manual, "Time Zone Rules").
  (when (equal? name "TZ") (putenv "TZ" (if (null? value) "" value)))
  value)
(defprim (system-name) (let ([h (getenv "HOST")]) (or h (with-handlers ([exn:fail? (lambda (e) "localhost")]) ((dynamic-require 'racket/os 'gethostname))))))
(defprim (float-time . _) (/ (current-inexact-milliseconds) 1000.0))
(defprim (current-time . _)
  (define s (inexact->exact (floor (/ (current-inexact-milliseconds) 1000))))
  (list (quotient s 65536) (remainder s 65536) 0 0))
(defprim (current-time-string . _) (number->string (current-seconds)))
;; Hashes (manual, "Checksum/Hash"). Text is hashed as UTF-8, a unibyte string as its bytes.
(define (text-bytes s)
  (if (hash-ref unibyte-strings s #f)
      (apply bytes (for/list ([c (in-string s)]) (bitwise-and (char->integer c) 255)))
      (string->bytes/utf-8 s)))
(define (hex b) (apply string-append (for/list ([x (in-bytes b)])
                                       (string-append (if (< x 16) "0" "") (number->string x 16)))))
(defprim (secure-hash-algorithms) (list 'md5 'sha1 'sha224 'sha256))
(defprim (edom--secure-hash algorithm text [binary '()])
  (define b (text-bytes text))
  (define digest
    (case algorithm
      [(md5) (let ([h (md5 b #f)]) h)]
      [(sha1) (sha1-bytes b)]
      [(sha224) (sha224-bytes b)]
      [(sha256) (sha256-bytes b)]
      [(sha384 sha512)
       (signal 'edom-unsupported (list 'secure-hash (format "the ~a algorithm" algorithm)))]
      [else (signal 'error (list (format "Invalid algorithm arg: ~a" algorithm)))]))
  (cond [(truthy? binary)
         (define s (list->string (for/list ([x (in-bytes digest)]) (integer->char x))))
         (hash-set! unibyte-strings s #t)
         s]
        [else (string-copy (hex digest))]))

(defprim (garbage-collect . _) (collect-garbage) '())
(defprim (garbage-collect-maybe factor)
  (unless (and (exact-integer? factor) (> factor 0)) (wrong-type 'wholenump factor))
  (collect-garbage 'minor)
  't)

;; ---------------------------------------------------------------------------------------------
;; Numbers

(define (num x)
  (cond [(el-number? x) x]
        [(el-marker? x) (marker-position-of x)]
        [else (wrong-type 'number-or-marker-p x)]))
(define (int x) (if (exact-integer? x) x (wrong-type 'integerp x)))

(define (fold-arith op init)
  (case-lambda
    [() init]
    [(a) (op init (num a))]
    [(a b) (op (num a) (num b))]
    [(a . rest) (for/fold ([acc (num a)]) ([x (in-list rest)]) (op acc (num x)))]))

(defprims
  [+ (fold-arith + 0)]
  [* (fold-arith * 1)])

(defprim -
  (case-lambda
    [() 0]
    [(a) (- (num a))]
    [(a b) (- (num a) (num b))]
    [(a . rest) (for/fold ([acc (num a)]) ([x (in-list rest)]) (- acc (num x)))]))

(define (div a b)
  (cond [(and (exact-integer? a) (exact-integer? b))
         (when (eqv? b 0) (signal 'arith-error '()))
         (quotient a b)]
        [else (/ (exact->inexact (num a)) (exact->inexact (num b)))]))
(defprim /
  (case-lambda
    [(a) (div 1 a)]
    [(a b) (div a b)]
    [(a . rest)
     ;; If any argument is a float the whole computation is done in floating point.
     (if (ormap flonum? rest)
         (for/fold ([acc (exact->inexact (num a))]) ([x (in-list rest)]) (div acc x))
         (for/fold ([acc a]) ([x (in-list rest)]) (div acc x)))]))

(defprim (% a b)
  (when (eqv? (int b) 0) (signal 'arith-error '()))
  (remainder (int a) b))
(defprim (mod a b)
  (cond [(and (exact-integer? a) (exact-integer? b))
         (when (eqv? b 0) (signal 'arith-error '()))
         (modulo a b)]
        [else
         (let* ([a (exact->inexact (num a))] [b (exact->inexact (num b))])
           (- a (* b (floor (/ a b)))))]))
(defprim (1+ a) (+ (num a) 1))
(defprim (1- a) (- (num a) 1))
(defprim (abs a) (abs (num a)))

(define (compare op)
  (case-lambda
    [(a) (num a) 't]
    [(a b) (bool (op (num a) (num b)))]
    [(a b . rest)
     (bool (let loop ([a a] [xs (cons b rest)])
             (or (null? xs)
                 (and (op (num a) (num (car xs))) (loop (car xs) (cdr xs))))))]))
(defprims
  [= (compare =)] [< (compare <)] [> (compare >)] [<= (compare <=)] [>= (compare >=)])
(defprim (/= a b) (bool (not (= (num a) (num b)))))

(define (min/max pick)
  (lambda (a . rest)
    (for/fold ([acc (num a)]) ([x0 (in-list rest)])
      (define x (num x0))
      (cond [(and (flonum? x) (not (= x x))) x]
            [(and (flonum? acc) (not (= acc acc))) acc]
            [(pick x acc) x]
            [else acc]))))
(defprims [max (min/max >)] [min (min/max <)])

(define (rounder exact-op float-op)
  (lambda (a [d '()])
    (cond
      [(null? d)
       (cond [(exact-integer? a) a]
             [(flonum? a)
              (when (or (infinite? a) (nan? a)) (signal 'overflow-error (list a)))
              (inexact->exact (float-op a))]
             [else (wrong-type 'numberp a)])]
      [(and (exact-integer? a) (exact-integer? d))
       (when (eqv? d 0) (signal 'arith-error '()))
       (exact-op a d)]
      [else
       (define q (/ (exact->inexact (num a)) (exact->inexact (num d))))
       (when (or (infinite? q) (nan? q)) (signal 'overflow-error '()))
       (inexact->exact (float-op q))])))

;; Emacs rounds halves away from zero.
(define (round-away x) (if (< x 0) (- (floor (+ (- x) 0.5))) (floor (+ x 0.5))))
(define (exact-round-away a d)
  (define q (/ a d))
  (if (< q 0) (- (floor (+ (- q) 1/2))) (floor (+ q 1/2))))

(defprims
  [floor (rounder (lambda (a d) (floor (/ a d))) floor)]
  [ceiling (rounder (lambda (a d) (ceiling (/ a d))) ceiling)]
  [truncate (rounder quotient truncate)]
  [round (rounder exact-round-away round-away)])
(defprim (ffloor x) (floor (exact->inexact (num x))))
(defprim (fceiling x) (ceiling (exact->inexact (num x))))
(defprim (ftruncate x) (truncate (exact->inexact (num x))))
(defprim (fround x) (round-away (exact->inexact (num x))))
(defprim (float x) (exact->inexact (num x)))
(defprim (expt a b)
  (if (and (exact-integer? a) (exact-nonnegative-integer? b))
      (expt a b)
      (let ([r (expt (exact->inexact (num a)) (exact->inexact (num b)))])
        (if (real? r) r +nan.0))))
(defprim (sqrt x) (let ([x (exact->inexact (num x))]) (if (< x 0.0) +nan.0 (sqrt x))))
(defprim (exp x) (exp (exact->inexact (num x))))
(defprim (log x [base '()])
  (define v (exact->inexact (num x)))
  (define (ln v) (cond [(= v 0.0) -inf.0] [(< v 0.0) +nan.0] [else (log v)]))
  (if (null? base) (ln v) (/ (ln v) (ln (exact->inexact (num base))))))
(defprim (sin x) (sin (exact->inexact (num x))))
(defprim (cos x) (cos (exact->inexact (num x))))
(defprim (tan x) (tan (exact->inexact (num x))))
(defprim (asin x) (let ([r (asin (exact->inexact (num x)))]) (if (real? r) r +nan.0)))
(defprim (acos x) (let ([r (acos (exact->inexact (num x)))]) (if (real? r) r +nan.0)))
(defprim (atan y [x '()])
  (if (null? x) (atan (exact->inexact (num y))) (atan (exact->inexact (num y)) (exact->inexact (num x)))))
(defprim (isnan x) (bool (and (flonum? x) (nan? x))))
(defprim (logand . xs) (apply bitwise-and (map int xs)))
(defprim (logior . xs) (apply bitwise-ior (map int xs)))
(defprim (logxor . xs) (apply bitwise-xor (map int xs)))
(defprim (lognot x) (bitwise-not (int x)))
(defprim (ash x n) (arithmetic-shift (int x) (int n)))
(defprim (lsh x n) (arithmetic-shift (int x) (int n)))
(defprim (logcount x) (let loop ([x (if (< x 0) (bitwise-not x) x)] [n 0])
                        (if (zero? x) n (loop (arithmetic-shift x -1) (+ n (bitwise-and x 1))))))
(defprim (zerop x) (bool (zero? (num x))))
(defprim (cl-plusp x) (bool (> (num x) 0)))
(defprim (cl-minusp x) (bool (< (num x) 0)))
(defprim (cl-evenp x) (bool (even? (int x))))
(defprim (cl-oddp x) (bool (odd? (int x))))
(defprim (random [limit '()])
  (cond [(and (exact-integer? limit) (> limit 0))
         (if (<= limit 4294967087) (random limit) (modulo (random-bits 128) limit))]
        [else (- (random 4294967087) 2147483648)]))
(define (random-bits n)
  (for/fold ([acc 0]) ([_ (in-range (quotient n 16))]) (+ (* acc 65536) (random 65536))))
(defprim (cl-random limit . _)
  (if (flonum? limit) (* limit (random)) (random limit)))
(defprim (number-to-string n) (princ-to-string (num n)))
(defprim (cl-parse-integer s . _) (or (string->number (string-trim s)) (signal 'error (list "Not an integer string"))))
(defprim (cl-signum x) (cond [(> x 0) 1] [(< x 0) -1] [else 0]))
(defprim (cl-isqrt x) (integer-sqrt x))
(defprim (cl-gcd . xs) (apply gcd xs))
(defprim (cl-lcm . xs) (apply lcm xs))
(defprim (cl-floor a [d 1]) (let ([q (floor (/ a d))]) (list (if (flonum? q) (inexact->exact q) q) (- a (* q d)))))
(defprim (cl-mod a b) (- a (* b (floor (/ a b)))))
(defprim (cl-rem a b) (- a (* b (truncate (/ a b)))))

(defvar! 'most-positive-fixnum (sub1 (expt 2 61)))
(defvar! 'most-negative-fixnum (- (expt 2 61)))
(defvar! 'float-pi pi)
(defvar! 'pi pi)
(defvar! 'float-e (exp 1.0))
(defvar! 'emacs-major-version 30)
(defvar! 'emacs-minor-version 1)
(defvar! 'emacs-version "30.1")
(defvar! 'system-type 'darwin)
(defvar! 'noninteractive 't)
(defvar! 'current-prefix-arg '())
(defvar! 'debug-on-error '())
(defvar! 'print-length '())
(defvar! 'print-level '())
(defvar! 'print-quoted 't)
(defvar! 'print-escape-newlines '())
(defvar! 'standard-output 't)
(defvar! 'inhibit-read-only '())
(defvar! 'max-lisp-eval-depth 1600)

;; ---------------------------------------------------------------------------------------------
;; Hash tables: Racket mutable hashes. Iteration order is not insertion order.

(defprim (make-hash-table . args)
  (define test (plist-lookup args ':test 'eql))
  ;; :weakness key (or t) holds keys weakly; value weakness is not kept (the table is strong).
  (define weak? (memq (plist-lookup args ':weakness '()) '(key t key-or-value)))
  (case test
    [(eq) (if weak? (make-weak-hasheq) (make-hasheq))]
    [(eql) (if weak? (make-weak-hasheqv) (make-hasheqv))]
    [(equal) (if weak? (make-weak-hash) (make-hash))]
    [else (signal 'error (list "Invalid hash table test" test))]))
(define (check-hash h) (if (hash? h) h (wrong-type 'hash-table-p h)))
(defprim (gethash k h [default '()]) (hash-ref (check-hash h) k default))
(defprim (puthash k v h) (hash-set! (check-hash h) k v) (claim-lambdas! v) v)
(defprim (remhash k h) (hash-remove! (check-hash h) k) '())
(defprim (clrhash h) (hash-clear! (check-hash h)) h)
(defprim (hash-table-count h) (hash-count (check-hash h)))
(defprim (hash-table-size h) (hash-count (check-hash h)))
(defprim (hash-table-test h)
  (cond [(hash-eq? (check-hash h)) 'eq] [(hash-eqv? h) 'eql] [else 'equal]))
(defprim (maphash f h)
  (for ([(k v) (in-hash (hash-copy (check-hash h)))]) (funcall f k v))
  '())
(defprim (hash-table-keys h) (hash-keys (check-hash h)))
(defprim (hash-table-values h) (hash-values (check-hash h)))
(defprim (hash-table-contains-p k h) (bool (hash-has-key? (check-hash h) k)))
(defprim (hash-table-empty-p h) (bool (zero? (hash-count (check-hash h)))))
(defprim (copy-hash-table h) (hash-copy (check-hash h)))
(defprim (sxhash-equal v) (bitwise-and (equal-hash-code v) #xFFFFFFF))
(defprim (sxhash-eq v) (bitwise-and (eq-hash-code v) #xFFFFFFF))
(defprim (sxhash v) (bitwise-and (equal-hash-code v) #xFFFFFFF))
