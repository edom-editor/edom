#lang racket/base
;; What a file of Elisp calls: the functions named in call position (and by `#'`, and as the
;; quoted first argument of `funcall` and `apply`), after macro expansion, per top-level
;; definition. Used to tell, once a library is loaded, which functions it needs that
;; elisp-lite does not have (docs/design/decisions/elisp-lite.md C-16), and which buffer primitives a command
;; reaches (its effect class, C-18).
;;
;; This is a static over-approximation: a call in a branch that never runs counts. A call
;; through a variable (`(funcall f)`) is not seen.

(require racket/list
         "core.rkt"
         "compile.rkt")

(provide (protect-out file-calls
         call-graph
         fboundp-guards
         form-definition-name))

;; The name a top-level form defines, if it is a function definition: (defun NAME ...),
;; (defmacro NAME ...), (defalias 'NAME ...), (fset 'NAME ...), after expansion.
(define (form-definition-name x)
  (cond
    [(not (pair? x)) #f]
    [(and (memq (car x) '(defun defmacro)) (pair? (cdr x)) (symbol? (cadr x))) (cadr x)]
    [(and (memq (car x) '(defalias fset)) (pair? (cdr x)) (quoted-symbol (cadr x)))]
    [else #f]))

(define (quoted-symbol x)
  (and (pair? x) (memq (car x) '(quote function)) (pair? (cdr x)) (symbol? (cadr x))
       (not (null? (cadr x))) (cadr x)))

(define (proper-list x) (let loop ([x x]) (if (pair? x) (cons (car x) (loop (cdr x))) '())))

;; Walk an expanded form, calling (record! symbol) for each function it names. `local` is
;; the list of lexically bound function names (cl-flet, cl-labels) in scope.
(define (walk x record! local)
  (define (w y) (walk y record! local))
  (define (ws ys) (for-each w (proper-list ys)))
  (define (body-of-lambda l) (when (and (pair? l) (pair? (cdr l))) (ws (cddr l))))
  (when (pair? x)
    (define head (car x))
    (define args (proper-list (cdr x)))
    (case head
      [(quote) (void)]
      [(function)
       (define f (and (pair? args) (car args)))
       (cond [(and (symbol? f) (not (null? f))) (unless (memq f local) (record! f))]
             [(and (pair? f) (eq? (car f) 'lambda)) (body-of-lambda f)]
             [else (void)])]
      [(lambda) (body-of-lambda x)]
      [(let let*)
       (when (pair? args)
         (for ([b (in-list (proper-list (car args)))] #:when (pair? b)) (ws (cdr b)))
         (ws (cdr args)))]
      [(cond) (for ([c (in-list args)]) (ws c))]
      [(condition-case)
       (when (>= (length args) 2)
         (w (cadr args))
         (for ([h (in-list (cddr args))] #:when (pair? h)) (ws (cdr h))))]
      [(setq) (for ([a (in-list args)] [i (in-naturals)] #:when (odd? i)) (w a))]
      [(defun defmacro) (when (>= (length args) 2) (ws (cddr args)))]
      [(defvar defconst) (when (>= (length args) 2) (w (cadr args)))]
      [(interactive) (when (and (pair? args) (pair? (car args))) (w (car args)))]
      [(cl-flet cl-labels cl-macrolet)
       (define bindings (if (pair? args) (proper-list (car args)) '()))
       (define names (filter symbol? (map (lambda (b) (if (pair? b) (car b) #f)) bindings)))
       (define local* (append names local))
       (for ([b (in-list bindings)] #:when (and (pair? b) (pair? (cdr b))))
         (if (and (eq? head 'cl-flet) (null? (cddr b)))
             (walk (cadr b) record! local)          ; (NAME EXPR)
             (for ([y (in-list (proper-list (cddr b)))])
               (walk y record! (if (eq? head 'cl-labels) local* local)))))
       (for ([y (in-list (if (pair? args) (cdr args) '()))]) (walk y record! local*))]
      [else
       (cond
         [(and (symbol? head) (not (null? head)))
          (unless (or (special-form? head) (memq head local)) (record! head))
          ;; (funcall 'f ...), (apply 'f ...), (defalias 'name 'target)
          (when (and (memq head '(funcall apply)) (pair? args))
            (define q (quoted-symbol (car args)))
            (when q (record! q)))
          (when (and (memq head '(defalias fset)) (= (length args) 2))
            (define q (quoted-symbol (cadr args)))
            (when q (record! q)))
          (ws args)]
         [(and (pair? head) (eq? (car head) 'lambda)) (body-of-lambda head) (ws args)]
         [else (ws args)])])))

(define (expand x)
  (with-handlers ([exn:fail? (lambda (e) x)]) (el-macroexpand-all x)))

;; Every function each top-level form names: a list of (definition-name-or-#f . symbols),
;; one per definition, in order. A `progn` at top level (what `define-minor-mode` and similar
;; macros expand to) is split into its forms.
(define (call-graph forms)
  (append*
   (for/list ([form (in-list forms)])
     (let split ([x (expand form)])
       (cond
         [(and (pair? x) (eq? (car x) 'progn)) (append* (map split (proper-list (cdr x))))]
         [else
          (define seen (make-hasheq))
          (walk x (lambda (s) (hash-set! seen s #t)) '())
          (list (cons (form-definition-name x) (hash-keys seen)))])))))

;; symbol -> the definitions (or "top level") that call it, over all forms.
(define (file-calls forms)
  (define calls (make-hasheq))
  (for ([entry (in-list (call-graph forms))])
    (define where (or (car entry) 'top-level))
    (for ([s (in-list (cdr entry))])
      (hash-update! calls s (lambda (l) (if (memq where l) l (cons where l))) '())))
  calls)

;; The symbols a file tests with `fboundp` (or `functionp`): calls it makes only when the
;; function exists.
(define (fboundp-guards forms)
  (define found (make-hasheq))
  (let loop ([x forms])
    (when (pair? x)
      (when (and (memq (car x) '(fboundp functionp)) (pair? (cdr x)))
        (define q (quoted-symbol (cadr x)))
        (when q (hash-set! found q #t)))
      (loop (car x))
      (loop (cdr x))))
  found)
