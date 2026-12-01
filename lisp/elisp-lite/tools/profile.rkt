#lang racket/base
;; Where loading Elisp goes, and what a call across principals costs (C-22 round 1; results
;; in docs/design/measurements.md):
;;
;;   nix develop -c racket lisp/elisp-lite/tools/profile.rkt load dash
;;   nix develop -c racket lisp/elisp-lite/tools/profile.rkt load compat cond-let llama transient
;;   nix develop -c racket lisp/elisp-lite/tools/profile.rkt calls [--runs N]
;;
;; `load` loads the libraries named (from third_party/, in order, as `require' would, not
;; as guarded packages) and splits the time into read (text to forms), expand
;; (macroexpand-all of each top-level form, after the forms before it have run), compile
;; (expanded form to closures) and run, and reports the memory retained after a major GC.
;; A form that fails stops its file, as `load' would; the report says where. Run one
;; `load` per process so that nothing loaded before skews the memory figure.
;;
;; `calls` times a call into a function of a guarded package from outside it
;; (runtime/package.rkt's `call-as-package`, a thread per call), against a plain call and
;; a call from inside the same package.

(require racket/cmdline
         racket/file
         racket/list
         racket/math
         "../main.rkt"
         "../read.rkt"
         "../suite.rkt"
         (only-in "../core.rkt" sym-cell with-dynamic current-load-file)
         (only-in "../compile.rkt" el-macroexpand el-macroexpand-all compile-form empty-cenv
                  special-form?)
         "../../runtime/package.rkt")

(module test racket/base)   ; a tool, not a test

(define runs 20000)
(define-values (mode args)
  (command-line #:once-each [("--runs") n "Calls per measurement (default 20000)"
                                        (set! runs (string->number n))]
                #:args (mode . args) (values mode args)))

(define (memory)
  (collect-garbage 'major)
  (collect-garbage 'major)
  (current-memory-use))

(define (ms t0) (- (current-inexact-milliseconds) t0))

;; ---------------------------------------------------------------------------------------------
;; Loading, by phase

(define t-read 0.0) (define t-expand 0.0) (define t-compile 0.0) (define t-run 0.0)
(define forms-n 0)

;; As el-eval-toplevel: a top-level `progn' is taken a form at a time.
(define (eval-phased! form)
  (define t0 (current-inexact-milliseconds))
  (define top (if (and (pair? form) (symbol? (car form)) (not (special-form? (car form))))
                  (el-call (lambda () (el-macroexpand form)))
                  form))
  (cond
    [(and (pair? top) (memq (car top) '(progn eval-when-compile eval-and-compile)))
     (set! t-expand (+ t-expand (ms t0)))
     (for ([f (in-list (cdr top))]) (eval-phased! f))]
    [else
     (define expanded (el-call (lambda () (el-macroexpand-all top))))
     (define t1 (current-inexact-milliseconds))
     (set! t-expand (+ t-expand (- t1 t0)))
     (define compiled (el-call (lambda () (compile-form expanded empty-cenv))))
     (define t2 (current-inexact-milliseconds))
     (set! t-compile (+ t-compile (- t2 t1)))
     (el-call (lambda () (compiled #f)))
     (set! t-run (+ t-run (ms t2)))
     (set! forms-n (add1 forms-n))]))

(define (load-phased! path)
  (define t0 (current-inexact-milliseconds))
  (define text (file->string path))
  (define forms (parameterize ([current-shorthands (file-shorthands text)]) (el-read-all text)))
  (set! t-read (+ t-read (ms t0)))
  (el-set! 'load-file-name (path->string path))
  (begin0
    (with-handlers ([exn:fail? (lambda (e) (exn-message e))])
      (parameterize ([current-load-file (path->string path)])
        (for ([f (in-list forms)]) (eval-phased! f)))
      #f)
    (el-set! 'load-file-name '())))

(define (library-path name)
  (define dir (third-party-dir name))
  (define lisp (build-path dir "lisp" (string-append name ".el")))
  (if (file-exists? lisp) lisp (build-path dir (string-append name ".el"))))

(define (profile-load names)
  (for ([n (in-list names)])
    (define d (third-party-dir n))
    (el-add-load-path! d)
    (when (directory-exists? (build-path d "lisp")) (el-add-load-path! (build-path d "lisp"))))
  (define before (memory))
  (define t0 (current-inexact-milliseconds))
  (define lines 0)
  (define errors
    (for/list ([n (in-list names)])
      (define p (library-path n))
      (set! lines (+ lines (length (file->lines p))))
      (define err (load-phased! p))
      ;; As `require' would have.
      (el-call 'provide (string->symbol n))
      (and err (format "~a: ~a" n err))))
  (define total (ms t0))
  (define after (memory))
  (printf "| ~a | ~a | ~a | ~a | ~a | ~a | ~a | ~a | ~a |\n"
          (string-join* names) lines forms-n
          (real->decimal-string total 1) (real->decimal-string t-read 1)
          (real->decimal-string t-expand 1) (real->decimal-string t-compile 1)
          (real->decimal-string t-run 1)
          (real->decimal-string (/ (- after before) 1048576.0) 1))
  (for ([e (in-list errors)] #:when e) (printf "stopped: ~a\n" e)))

(define (string-join* xs) (apply string-append (add-between xs " ")))

;; ---------------------------------------------------------------------------------------------
;; Calls across principals

(define (time-per-call thunk n)
  (thunk)
  (collect-garbage)
  (define t0 (current-inexact-milliseconds))
  (for ([i (in-range n)]) (thunk))
  (/ (* 1000.0 (ms t0)) n)) ; microseconds

(define (profile-calls)
  (define dir (make-temporary-file "edom-profile-~a" 'directory))
  (define-values (a _ia) (guard-package! (build-path dir "a.el") #:name "profile-a"))
  (define-values (b _ib) (guard-package! (build-path dir "b.el") #:name "profile-b"))
  (define (f x) (+ x 1))
  (define fa (principal-procedure a f))          ; f as package a
  (define fb (principal-procedure b f))
  (define ga (principal-procedure a (lambda (x) (fb x))))   ; a's code calling b's
  (define ha (principal-procedure a (lambda (x) (fa x))))   ; a's code calling its own
  (define small (max 1 (quotient runs 10)))
  (define rows
    (list (list "plain Racket call" (time-per-call (lambda () (f 1)) (* runs 50)))
          (list "Elisp funcall of a primitive" (time-per-call (lambda () (el-call '1+ 1)) runs))
          (list "owner calls package a's function" (time-per-call (lambda () (fa 1)) small))
          (list "package a calls its own function" (time-per-call (lambda () (ha 1)) small))
          (list "package a calls package b's function" (time-per-call (lambda () (ga 1)) small))))
  (printf "| call | us per call |\n|---|---|\n")
  (for ([r (in-list rows)])
    (printf "| ~a | ~a |\n" (car r) (real->decimal-string (cadr r) 2)))
  (delete-directory/files dir))

(case mode
  [("load") (profile-load args)]
  [("calls") (profile-calls)]
  [else (raise-user-error 'profile "mode is `load` or `calls`")])
