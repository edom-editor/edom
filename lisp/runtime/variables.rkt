#lang racket/base
;; The control Lisp's variables, for describe-variable (decision 0040).
;;
;; A variable is a top-level `(define NAME EXPR)` of a control Lisp module (an init file or
;; a file it requires), or one evaluated with eval-region and friends. The module language
;; and the evaluator note each with its file and line and a thunk that reads its value now,
;; so `set!` is seen, and its docstring, if it has one. A name defined again (a file
;; evaluated after it was loaded) is the definition evaluated
;; last. Function definitions, `(define (f x) ...)`, are not variables: they are functions,
;; noted for describe-function (decision 0079) with their argument list and docstring.

(require (only-in "package.rkt" package-guarded?))

(provide (protect-out note-variable!
         lookup-variable
         variable-names
         (struct-out variable)
         note-function!
         lookup-function
         function-names
         (struct-out function-info)))

;; `file` is a path string (or a buffer's name), `line` from 1, `package` the package that
;; defined it (or #f), `value` a thunk, `doc` its docstring or #f (`(define x 5 "doc")`).
(struct variable (name file line package value doc))

;; name (string) -> variable
(define variables (make-hash))

;; Whether `package` may replace `old`, a record of the same name: a guarded package never
;; replaces another principal's, so the owner's `describe-variable` and `symbol-value` keep
;; the owner's (spec/lisp/control-library.md#R120).
(define (may-replace? package old old-package)
  (or (not old) (not (package-guarded? package)) (equal? package old-package)))

(define (note-variable! name file line package value [doc #f])
  (define old (hash-ref variables name #f))
  (when (may-replace? package old (and old (variable-package old)))
    (hash-set! variables name (variable name file line package value doc)))
  (void))

(define (lookup-variable name) (hash-ref variables name #f))

(define (variable-names) (sort (hash-keys variables) string<?))

;; A top-level `(define (NAME ARG ...) ["doc"] BODY ...)` of a control Lisp module.
;; `arglist` is how its arguments are written ("x [y] . rest"), `doc` its docstring or #f.
(struct function-info (name file line package arglist doc))

(define functions (make-hash))

(define (note-function! name file line package arglist [doc #f])
  (define old (hash-ref functions name #f))
  (when (may-replace? package old (and old (function-info-package old)))
    (hash-set! functions name (function-info name file line package arglist doc)))
  (void))

(define (lookup-function name) (hash-ref functions name #f))

(define (function-names) (sort (hash-keys functions) string<?))
