#lang racket/base
;; Core data model shared by every elisp-lite module: symbol cells, truth, signals, throw,
;; dynamic binding and function application. See docs/design/decisions/elisp-lite.md for the value mapping.

(require racket/unsafe/ops
         (for-syntax racket/base)
         (only-in "../runtime/package.rkt"
                  add-raised-converter! add-plain-type! plain-value
                  current-package package-guarded? principal-procedure check-unconfined!
                  procedure-principal call-as-package package-of-path package-holds-path?)
         (only-in "../runtime/api.rkt"
                  [registry-function api-registry-function]
                  [add-function-source! api-add-function-source!]))

(provide (protect-out (all-defined-out)))

;; ---------------------------------------------------------------------------------------------
;; Truth. nil is the empty list. Racket's #f is also treated as false so that results of Racket
;; predicates can flow into Elisp conditionals unconverted.

(define nil '())

(define-syntax-rule (truthy? e)
  (let ([v e]) (not (or (null? v) (eq? v #f)))))

(define-syntax-rule (bool e) (if e 't '()))

;; ---------------------------------------------------------------------------------------------
;; Symbol cells. Elisp symbols are Racket symbols (nil is '()); each has one cell holding its
;; value, function, property list and special flag. Compiled code closes over cells directly.

(define unbound (string->uninterned-symbol "unbound"))

;; `fowner` is the guarded package that set the function cell last, or #f for the owner
;; and edom's own Lisp (SEC-0084).
;; `owner-only` is #f, or how guarded code may use the variable (SEC-0092): 'copy (it reads
;; a copy and may not set it) or 'refuse (it may neither read nor set it).
(struct cell (name [value #:mutable] [function #:mutable] [plist #:mutable] [special? #:mutable]
                   [constant? #:mutable] [fowner #:auto #:mutable] [owner-only #:auto #:mutable])
  #:auto-value #f
  #:authentic)

(define cells (make-hasheq))

;; A record (manual, "Records"): slot 0 is its type, a symbol or a class record. `equal`
;; compares records slot by slot, as Emacs does.
(struct el-record (slots) #:transparent)

(define (sym-cell sym)
  (or (hash-ref cells sym #f)
      (let ([c (cell sym unbound '() '() #f #f)])
        (when (keyword-symbol? sym)
          (set-cell-value! c sym)
          (set-cell-constant?! c #t))
        (hash-set! cells sym c)
        c)))

(define (el-symbol? v) (or (symbol? v) (null? v)))

(define (keyword-symbol? s)
  (and (symbol? s)
       (symbol-interned? s)
       (let ([n (symbol->string s)])
         (and (> (string-length n) 0) (char=? (string-ref n 0) #\:)))))

(define (el-symbol-name s)
  (cond [(null? s) "nil"]
        [(symbol? s) (symbol->string s)]
        [else (wrong-type 'symbolp s)]))

;; The symbols read or interned so far, for `intern-soft' (Racket interns every symbol
;; it makes, so being a Racket symbol says nothing).
(define known-symbols (make-weak-hasheq))
(define (el-intern name)
  (if (string=? name "nil")
      '()
      (let ([s (string->symbol name)])
        (hash-set! known-symbols s #t)
        s)))

(let ([c (sym-cell '())]) (set-cell-value! c '()) (set-cell-constant?! c #t))
(let ([c (sym-cell 't)]) (set-cell-value! c 't) (set-cell-constant?! c #t))

;; ---------------------------------------------------------------------------------------------
;; Signals and throw

;; An Elisp error in flight. `symbol` is the error symbol, `data` the data list.
(struct el-signal exn:fail (symbol data))

;; Set by unsupported.rkt: the reason edom leaves out a function, or #f (C-23).
(define unsupported-reason-of (box (lambda (sym) #f)))

;; Set by print.rkt; formats the message of a signal for Racket-side display.
(define signal-message-formatter
  (box (lambda (sym data) (format "~a: ~s" sym data))))

(define (signal sym data)
  (raise (el-signal ((unbox signal-message-formatter) sym data)
                    (current-continuation-marks)
                    sym
                    data)))

(define (wrong-type pred v) (signal 'wrong-type-argument (list pred v)))
(define (args-out-of-range . data) (signal 'args-out-of-range data))
(define (el-error fmt . args) (signal 'error (list (apply format fmt args))))

;; A `throw` in flight.
(struct el-throw (tag value))

;; Tags of the catches currently on the stack, innermost first: the running thread's own,
;; so that Elisp entered on another thread (a command while this one is parked) neither sees
;; nor resets them (spec/lisp/elisp-lite.md#R118). A thread starts with its creator's (a
;; guarded call's thread, R26 of broker, throws to the caller's catches).
(define active-catches (make-thread-cell '() #t))
(define (get-active-catches) (thread-cell-ref active-catches))
(define (set-active-catches! v) (thread-cell-set! active-catches v))

;; What crosses out of a guarded package's code (runtime/package.rkt, SEC-0081): a signal
;; or a throw keeps its symbol or tag and its plain data, so a `condition-case` or `catch`
;; outside still sees it; records and markers are plain data.
(add-raised-converter!
 el-signal?
 (lambda (e)
   (el-signal (string->immutable-string (exn-message e))
              (let ([m (exn-continuation-marks e)])
                (if (continuation-mark-set? m) m (current-continuation-marks)))
              (let ([s (el-signal-symbol e)]) (if (el-symbol? s) s 'error))
              (plain-value (el-signal-data e)))))
(add-raised-converter!
 el-throw?
 (lambda (t) (el-throw (plain-value (el-throw-tag t)) (plain-value (el-throw-value t)))))
(add-plain-type!
 el-record?
 (lambda (r walk)
   (define slots (el-record-slots r))
   (define copied (walk slots))
   (cond [(eq? copied slots) r]
         [(vector? copied) (el-record copied)]
         [else copied])))

;; Convert any Racket exception raised inside Elisp code to (values error-symbol data).
(define (exn->condition e)
  (cond
    [(el-signal? e) (values (el-signal-symbol e) (el-signal-data e))]
    [(exn:fail:contract:arity? e)
     (values 'wrong-number-of-arguments (list (exn-message e)))]
    [(exn:fail:contract:divide-by-zero? e) (values 'arith-error '())]
    [(exn:fail:contract? e) (values 'wrong-type-argument (list (exn-message e)))]
    [(exn:fail:out-of-memory? e) (values 'error (list "Memory exhausted"))]
    [else (values 'error (list (exn-message e)))]))

;; ---------------------------------------------------------------------------------------------
;; Markers (manual, "Markers"). `buffer` is the buffer backend or #f when the marker points
;; nowhere; `offset` is 0-based; `type` is #t when insertion at the marker advances it. Markers
;; follow the edits elisp-lite makes (buffer.rkt). Arithmetic and comparisons accept a marker
;; as its position.

(struct el-marker ([buffer #:mutable] [offset #:mutable] [type #:mutable]))
(add-plain-type! el-marker? (lambda (m walk) m))

(define (marker-position-of m)
  (if (el-marker-buffer m)
      (add1 (el-marker-offset m))
      (signal 'error (list "Marker does not point anywhere"))))

;; Where `defun` of an interactive function and the key-binding functions send what they
;; define. #f: straight to the runtime (runtime/api.rkt). The package loader (package.rkt)
;; collects them instead, to register them once the package has loaded and been checked.
;; A registrar is called with (name effect-or-#f doc file line proc); effect #f means
;; undeclared. A binder with (layer key command-name).
(define current-command-registrar (make-parameter #f))
(define current-key-binder (make-parameter #f))

;; Called with the path of every file `load`, `require` and `load-file` read.
(define current-load-recorder (make-parameter void))

;; Unibyte strings and buffers (files.rkt): a string of characters below 256 marked here is
;; unibyte; text taken from a buffer marked here is.
(define unibyte-strings (make-weak-hasheq))
(define unibyte-buffers (make-weak-hasheq))

;; Called when the current buffer may have changed behind elisp-lite's back (a command
;; starts): swaps in that buffer's buffer-local values (editing.rkt).
(define buffer-switch-hook (box void))

;; ---------------------------------------------------------------------------------------------
;; Property lists on symbols

(define (plist-lookup plist prop [default '()])
  (let loop ([p plist])
    (cond [(and (pair? p) (pair? (cdr p)))
           (if (eq? (car p) prop) (cadr p) (loop (cddr p)))]
          [else default])))

(define (el-get sym prop) (plist-lookup (cell-plist (sym-cell sym)) prop))

(define (el-put sym prop val)
  (define c (sym-cell sym))
  (let loop ([p (cell-plist c)])
    (cond [(and (pair? p) (pair? (cdr p)))
           (if (eq? (car p) prop)
               (unsafe-set-immutable-car! (cdr p) val)
               (loop (cddr p)))]
          ;; A new property goes at the end, as `plist-put' puts it.
          [(null? (cell-plist c)) (set-cell-plist! c (list prop val))]
          [else
           (let last ([p (cell-plist c)])
             (if (and (pair? (cddr p)) (pair? (cdddr p)))
                 (last (cddr p))
                 (unsafe-set-immutable-cdr! (cdr p) (list prop val))))]))
  val)

;; Error symbols carry their parent conditions in the `error-conditions` property.
(define (define-error! name message [parents '(error)])
  (define parent-list (if (pair? parents) parents (list parents)))
  (define conds
    (cons name
          (let loop ([ps parent-list] [acc '()])
            (if (null? ps)
                (reverse acc)
                (loop (cdr ps)
                      (for/fold ([acc acc]) ([c (in-list (let ([cs (el-get (car ps) 'error-conditions)])
                                                           (if (null? cs) (list (car ps)) cs)))])
                        (if (memq c acc) acc (cons c acc))))))))
  (el-put name 'error-conditions conds)
  (el-put name 'error-message message)
  (void))

(void (el-put 'error 'error-conditions '(error)))
(void (el-put 'error 'error-message "error"))
(define-error! 'quit "Quit" '())
(void (el-put 'quit 'error-conditions '(quit)))
(define-error! 'user-error "")
(define-error! 'args-out-of-range "Args out of range")
(define-error! 'arith-error "Arithmetic error")
(define-error! 'overflow-error "Arithmetic overflow error" 'arith-error)
(define-error! 'range-error "Arithmetic range error" 'arith-error)
(define-error! 'domain-error "Arithmetic domain error" 'arith-error)
(define-error! 'beginning-of-buffer "Beginning of buffer")
(define-error! 'end-of-buffer "End of buffer")
(define-error! 'buffer-read-only "Buffer is read-only")
(define-error! 'circular-list "List contains a loop")
(define-error! 'cl-assertion-failed "Assertion failed")
(define-error! 'invalid-function "Invalid function")
(define-error! 'invalid-read-syntax "Invalid read syntax")
(define-error! 'invalid-regexp "Invalid regexp")
(define-error! 'end-of-file "End of file during parsing")
(define-error! 'no-catch "No catch for tag")
(define-error! 'scan-error "Scan error")
(define-error! 'search-failed "Search failed")
(define-error! 'setting-constant "Attempt to set a constant symbol")
(define-error! 'text-read-only "Text is read-only")
(define-error! 'void-function "Symbol's function definition is void")
(define-error! 'void-variable "Symbol's value as variable is void")
(define-error! 'wrong-number-of-arguments "Wrong number of arguments")
(define-error! 'wrong-type-argument "Wrong type argument")
(define-error! 'cyclic-function-indirection "Symbol's chain of function indirections contains a loop")
(define-error! 'file-error "File error")
(define-error! 'file-missing "File is missing" 'file-error)
(define-error! 'wrong-length-argument "Wrong length argument")
(define-error! 'recursion-error "Excessive recursive calling error")
(define-error! 'excessive-lisp-nesting "Lisp nesting exceeds `max-lisp-eval-depth'" 'recursion-error)
(define-error! 'json-error "generic json error")
(define-error! 'ert-test-failed "Test failed")
(define-error! 'ert-test-skipped "Test skipped")

;; ---------------------------------------------------------------------------------------------
;; Variables

(define (el-symbol-value sym)
  (define c (sym-cell sym))
  (define v (cell-value c))
  (cond [(eq? v unbound) (signal 'void-variable (list sym))]
        [(cell-owner-only c) (owner-only-read c v)]
        [else v]))

(define (el-set sym val)
  (define c (sym-cell sym))
  (when (cell-constant? c) (signal 'setting-constant (list sym)))
  (check-owner-write! c val)
  (set-cell-value! c val)
  val)

(define (defvar! sym val)
  (define c (sym-cell sym))
  (set-cell-special?! c #t)
  (when (eq? (cell-value c) unbound) (set-cell-value! c val))
  (void))

(define (defconst! sym val)
  (define c (sym-cell sym))
  (check-owner-write! c val)
  (set-cell-special?! c #t)
  (set-cell-value! c val)
  (void))

;; Run `thunk` with the cell's value dynamically bound to `val` (shallow binding: the old value
;; is restored on any exit).
(define (call-with-dynamic-binding c val thunk)
  (check-owner-write! c val)
  (define old (cell-value c))
  (dynamic-wind
   (lambda () (set-cell-value! c val))
   thunk
   (lambda () (set-cell-value! c old))))

(define-syntax-rule (with-dynamic ([c v] ...) body ...)
  (call-with-dynamic-bindings (list c ...) (list v ...) (lambda () body ...)))

(define (call-with-dynamic-bindings cs vals thunk)
  (for ([c (in-list cs)] [v (in-list vals)]) (check-owner-write! c v))
  (define olds (map cell-value cs))
  (dynamic-wind
   (lambda () (for-each set-cell-value! cs vals))
   thunk
   (lambda () (for-each set-cell-value! cs olds))))

;; ---------------------------------------------------------------------------------------------
;; Functions. A function value is a Racket procedure, a symbol naming one, or a `(lambda ...)`
;; list. A macro is kept in a function cell as a `macro-cell` (SEC-0092): Elisp sees it as the
;; pair (macro . procedure), made fresh each time it asks, so changing that pair with
;; `setcdr` changes nothing that the compiler reads.

;; Metadata for functions made by Elisp `lambda`/`defun`.
(struct fn-info (name params doc interactive) #:mutable)
(define fn-infos (make-weak-hasheq))
(define (procedure-info p) (hash-ref fn-infos p #f))

;; Set by compile.rkt: turns a (lambda ...) list into a procedure.
(define lambda-list->procedure (box #f))
;; Ephemeron-keyed: a lambda list a guarded package claimed (SEC-0105) is held by its
;; procedure, which must not keep it alive.
(define lambda-cache (make-ephemeron-hasheq))

(struct macro-cell (proc) #:authentic)

;; A macro: as a function cell keeps it, or the pair Elisp writes.
(define (macro-object? v) (or (macro-cell? v) (and (pair? v) (eq? (car v) 'macro))))

;; The procedure that expands macro `m`.
(define (macro-expander m)
  (define f (if (macro-cell? m) (macro-cell-proc m) (cdr m)))
  (if (procedure? f) f (resolve-function f)))

;; `f` as a function cell keeps it: a (macro . F) pair becomes a `macro-cell`.
(define (as-cell-function f)
  (if (and (pair? f) (eq? (car f) 'macro)) (macro-cell (cdr f)) f))

;; A function cell's content as Elisp sees it.
(define (function-data f)
  (if (macro-cell? f) (cons 'macro (macro-cell-proc f)) f))

;; A copy of the list structure (pairs, vectors and mutable strings) of `v`, at most
;; 100000 parts: what guarded code gets of data that is not its own (SEC-0092), so that
;; `setcar`, `setcdr` and `aset` on it change only the copy.
(define (copy-data v)
  (define budget 100000)
  (let walk ([v v])
    (set! budget (sub1 budget))
    (cond
      [(< budget 0) '()]
      [(pair? v) (cons (walk (car v)) (walk (cdr v)))]
      [(and (vector? v) (not (immutable? v))) (for/vector #:length (vector-length v) ([x (in-vector v)]) (walk x))]
      [(and (string? v) (not (immutable? v))) (string-copy v)]
      [else v])))

;; The export registry's function `sym` when no cell here defines it (decision 0184): a
;; function the runtime or the core holds, called through it (the core decides whether the
;; code running now may), or #f. Without a core, and for an uninterned symbol, #f.
(define (registry-fallback sym)
  (and (symbol? sym)
       (symbol-interned? sym)
       (api-registry-function sym #:sources? #f)))

;; elisp-lite's function cells are a source of the registry's functions for the owner's other
;; code in this runtime (the control Lisp's calls of names it does not define): an approved
;; library's `defun`s are callable from his init file (docs/design/package-model.md §2.3).
(define (cell-function-source sym)
  (define v (indirect-function sym))
  (and (not (eq? v unbound))
       (not (macro-object? v))
       (resolve-function sym)))
(api-add-function-source! cell-function-source)

;; Follow symbol indirections in function cells. Returns the final non-symbol object, or
;; `unbound` when void.
(define (indirect-function f)
  (let loop ([f f] [n 0])
    (cond [(null? f) unbound]
          [(symbol? f)
           (when (> n 100) (signal 'cyclic-function-indirection (list f)))
           (let ([v (cell-function (sym-cell f))])
             (if (null? v) unbound (loop v (add1 n))))]
          [else f])))

(define (resolve-function f)
  (cond
    [(procedure? f) f]
    [(null? f) (signal 'void-function (list '()))]
    [(symbol? f)
     (define v (indirect-function f))
     (cond [(procedure? v) v]
           [(eq? v unbound) (or (registry-fallback f) (signal 'void-function (list f)))]
           [else (resolve-function v)])]
    [(and (pair? f) (eq? (car f) 'lambda))
     (or (hash-ref lambda-cache f #f)
         ;; A lambda list a guarded package changed runs as that package (SEC-0105).
         (let ([by (mutated-principal f)])
           (and by (not (equal? by (guarded-principal))) (claim-lambda! by f)))
         (let ([p ((unbox lambda-list->procedure) f)])
           (hash-set! lambda-cache f p)
           p))]
    [else (signal 'invalid-function (list f))]))

;; ---------------------------------------------------------------------------------------------
;; Lambda lists a guarded package leaves where other code calls them (SEC-0105)
;;
;; A lambda list is data until it is called, and `resolve-function` compiles it as the
;; caller: a `(lambda ...)` a guarded package put in a hook, a variable, a property or a
;; list the owner's code later calls would run as the owner. So what guarded code writes
;; (a variable, `setcar`/`setcdr` and the list functions built on them, `aset`, `puthash`,
;; `put`) and what its functions return to other code is looked through, and each lambda
;; list in it that has not been compiled yet is claimed: the cache gets a procedure that
;; compiles it, as the package, when it is first called, and runs it as the package. A
;; pair guarded code changes in place is remembered, so that a lambda list it changed
;; (its body edited through a list it reached) is compiled as that package too.

;; Pairs and vectors looked through already: a walk stops at them, so pushing onto a long
;; list costs one step.
(define looked-through (make-weak-hasheq))
;; Pairs a guarded package changed in place -> that package.
(define mutated-by (make-weak-hasheq))

(define (lambda-list-shape? v)
  (and (pair? v) (eq? (car v) 'lambda) (pair? (cdr v))))

;; Cache for `f` a procedure that runs it as package `p`, compiled as `p` on its first call.
(define (claim-lambda! p f)
  (define compiled #f)
  (define proc
    (principal-procedure
     p
     (lambda args
       (unless compiled (set! compiled ((unbox lambda-list->procedure) f)))
       (apply compiled args))))
  (hash-set! lambda-cache f proc)
  proc)

;; Claim, for the guarded package whose code runs now, the lambda lists in `v` no one has
;; compiled yet. Bounded: a value of more than a million parts is looked through so far.
(define (claim-lambdas! v)
  (when (or (pair? v) (vector? v) (el-record? v))
    (define p (guarded-principal))
    (when p (claim-lambdas-as! p v))))

(define (claim-lambdas-as! p v)
  (define budget 1000000)
  (let walk ([v v])
    (cond
      [(<= budget 0) (void)]
      [(pair? v)
       (let loop ([v v])
         (cond
           [(and (pair? v) (> budget 0) (not (hash-ref looked-through v #f)))
            (set! budget (sub1 budget))
            (hash-set! looked-through v #t)
            (when (and (lambda-list-shape? v) (not (hash-ref lambda-cache v #f)))
              (claim-lambda! p v))
            (walk (car v))
            (loop (cdr v))]
           [(pair? v) (void)]
           [else (walk v)]))]
      [(and (vector? v) (not (immutable? v)) (not (hash-ref looked-through v #f)))
       (hash-set! looked-through v #t)
       (for ([x (in-vector v)]) (set! budget (sub1 budget)) (walk x))]
      [(el-record? v) (walk (el-record-slots v))]
      [else (void)])))

;; Guarded code changed pair `p` to hold `v`: claim what `v` brings, remember the change,
;; and a lambda list `p` heads is the package's now, compiled or not.
(define (guarded-mutation! p v)
  (define pr (guarded-principal))
  (when pr
    (claim-lambdas-as! pr v)
    (hash-set! mutated-by p pr)
    (when (lambda-list-shape? p) (claim-lambda! pr p))))

;; The guarded package that changed a pair of lambda list `f` in place, if one did.
(define (mutated-principal f)
  (and (positive? (hash-count mutated-by))
       (let ([budget 100000])
         (let walk ([v f])
           (cond
             [(or (not (pair? v)) (<= budget 0)) #f]
             [else
              (set! budget (sub1 budget))
              (or (hash-ref mutated-by v #f) (walk (car v)) (walk (cdr v)))])))))

(define funcall
  (case-lambda
    [(f) (if (procedure? f) (f) ((resolve-function f)))]
    [(f a) (if (procedure? f) (f a) ((resolve-function f) a))]
    [(f a b) (if (procedure? f) (f a b) ((resolve-function f) a b))]
    [(f a b c) (if (procedure? f) (f a b c) ((resolve-function f) a b c))]
    [(f . args) (apply (resolve-function f) args)]))

;; Proper-list check that never asks Racket's `list?` (whose result is cached on pairs, which
;; setcdr could invalidate).
(define (proper-list? v)
  (let loop ([slow v] [fast v])
    (cond [(null? fast) #t]
          [(not (pair? fast)) #f]
          [else
           (let ([fast (cdr fast)])
             (cond [(null? fast) #t]
                   [(not (pair? fast)) #f]
                   [else
                    (let ([fast (cdr fast)] [slow (cdr slow)])
                      (if (eq? fast slow) #f (loop slow fast)))]))])))

(define (check-list v)
  (unless (proper-list? v) (wrong-type 'listp v))
  v)

;; Copy a proper Elisp list into a fresh Racket list (safe to hand to `apply`).
(define (list-copy* v)
  (let loop ([v v])
    (cond [(pair? v) (cons (car v) (loop (cdr v)))]
          [(null? v) '()]
          [else (wrong-type 'listp v)])))

(define (el-apply f args)
  (apply (resolve-function f) (list-copy* args)))

(define (setcar! p v) (unsafe-set-immutable-car! p v) (guarded-mutation! p v))
(define (setcdr! p v) (unsafe-set-immutable-cdr! p v) (guarded-mutation! p v))

;; ---------------------------------------------------------------------------------------------
;; Primitive registration

(define (fset! sym f)
  (define c (sym-cell sym))
  (set-cell-function! c (as-cell-function f))
  (set-cell-fowner! c #f))

;; ---------------------------------------------------------------------------------------------
;; Functions of guarded packages (SEC-0084)
;;
;; There is one obarray: a function cell set by one package is called by everyone, edom's
;; own Elisp included. So a function a guarded package makes runs as that package whoever
;; calls it (`principal-procedure`: its closures are made so in compile.rkt), and a guarded
;; package sets only function cells that are empty or its own: it may not redefine what
;; the owner, edom or another package defined. The owner may redefine anything.

;; The guarded package whose code runs now, or #f.
(define (guarded-principal)
  (define p (current-package))
  (and p (package-guarded? p) p))

;; `f` as package `p` leaves it in a function cell: a procedure runs as `p`, and a lambda
;; list is compiled now, as `p`, rather than later by whoever calls it.
(define (principal-function p f)
  (cond
    [(procedure? f)
     (define w (principal-procedure p f))
     (define info (procedure-info f))
     (when (and info (not (eq? w f))) (hash-set! fn-infos w info))
     w]
    [(and (pair? f) (eq? (car f) 'lambda)) (principal-function p (resolve-function f))]
    [(and (pair? f) (eq? (car f) 'macro)) (macro-cell (principal-function p (cdr f)))]
    [(macro-cell? f) (macro-cell (principal-function p (macro-cell-proc f)))]
    [else f]))

;; The guarded package that made macro `m`, when that is not the code running now (or
;; compiled now): its expansion is that package's code (SEC-0092).
(define (foreign-macro-principal m)
  (define f (if (macro-cell? m) (macro-cell-proc m) (and (pair? m) (cdr m))))
  (define p (and (procedure? f) (procedure-principal f)))
  (and p (not (equal? p (guarded-principal))) p))

;; What the code running now gets of `c`'s function (`symbol-function`): the cell's content,
;; a copy of its list structure when the caller is guarded and the cell not its own.
(define (cell-function-for-caller c)
  (define f (function-data (cell-function c)))
  (define p (guarded-principal))
  (if (and p (pair? f) (not (equal? p (cell-fowner c)))) (copy-data f) f))

;; A guarded package may set a function cell that is empty or its own, never one the owner,
;; edom or another guarded package set (SEC-0084, SEC-0092; spec/lisp/elisp-lite.md#R115):
;; a package loaded after `dash` that redefined `-map` would get every caller's arguments
;; and decide what they use.
(define (may-set-function? c)
  (and (not (reserved-function? (cell-name c)))
       (or (null? (cell-function c))
           (equal? (cell-fowner c) (guarded-principal)))))

;; Names no guarded package may define even while they are unbound (SEC-0105): edom leaves
;; them out (unsupported.rkt), and the owner's code that calls them hands them secrets (a
;; password read, the credentials auth-source finds).
(define reserved-functions (make-hasheq))
(define (reserve-function! sym) (hash-set! reserved-functions sym #t))
(define (reserved-function? sym)
  (and (symbol? sym)
       (or (hash-ref reserved-functions sym #f)
           (let ([name (symbol->string sym)])
             (and (>= (string-length name) 11) (string=? (substring name 0 11) "auth-source"))))))

;; Set `c`'s function to `f`, as the code running now.
(define (set-function! c f)
  (define p (guarded-principal))
  (cond
    [p
     (check-unconfined! "define Elisp functions")
     (unless (may-set-function? c)
       (signal 'error
               (list (cond
                       [(reserved-function? (cell-name c))
                        (format "~a may not define ~a, which is the owner's" p (cell-name c))]
                       [(cell-fowner c)
                        (format "~a may not redefine ~a, which ~a defined" p (cell-name c)
                                (cell-fowner c))]
                       [else
                        (format "~a may not redefine ~a, which the owner defined" p (cell-name c))]))))
     (set-cell-function! c (as-cell-function (principal-function p f)))
     (set-cell-fowner! c (if (null? f) #f p))]
    [else
     (set-cell-function! c (as-cell-function f))
     (set-cell-fowner! c #f)]))

;; ---------------------------------------------------------------------------------------------
;; Variables only the owner sets (SEC-0092)
;;
;; What decides which files run as the owner, which programs run and with what environment:
;; guarded code may not set them (with `setq`, `set`, a `let` or `makunbound`), and reads a
;; copy of them, or nothing at all for the environment's secrets.

(define (owner-only! sym how) (set-cell-owner-only! (sym-cell sym) how))

(define (owner-only-refusal c what)
  (signal 'error (list (format "~a may not ~a ~a: only the owner does" (guarded-principal) what (cell-name c)))))

;; Raise if guarded code may not set `c` to `v`. `load-path` takes directories of the
;; package's own besides those it has.
(define (check-owner-write! c [v unbound])
  ;; What a guarded package writes is looked through for lambda lists (SEC-0105).
  (claim-lambdas! v)
  (when (cell-owner-only c)
    (define p (guarded-principal))
    (when (and p (not (and (eq? (cell-name c) 'load-path) (own-load-path? p (cell-value c) v))))
      (owner-only-refusal c "set"))))

(define (own-load-path? p old new)
  (and (or (null? old) (pair? old))
       (let loop ([v new] [n 0])
         (cond [(null? v) #t]
               [(or (not (pair? v)) (> n 10000)) #f]
               [else (and (string? (car v))
                          (or (and (proper-list? old) (member (car v) old))
                              (package-holds-path? p (car v)))
                          (loop (cdr v) (add1 n)))]))))

;; The value of owner-only `c` as the code running now reads it.
(define (owner-only-read c v)
  (define p (guarded-principal))
  (cond
    [(not p) v]
    [(eq? (cell-owner-only c) 'refuse) (owner-only-refusal c "read")]
    [else (copy-data v)]))

(define-syntax (defprim stx)
  (syntax-case stx ()
    [(_ (name . args) body ...)
     #'(fset! 'name (let ([name (lambda args body ...)]) name))]
    [(_ name expr)
     #'(fset! 'name expr)]))

(define-syntax-rule (defprims [name expr] ...)
  (begin (fset! 'name expr) ...))

;; Source positions of forms read from files: pair -> line number.
(define form-lines (make-weak-hasheq))
(define current-load-file (make-parameter #f))

;; Features implemented natively that are set up on first `require`: feature -> thunk.
(define lazy-features (make-hasheq))
