#lang racket/base
;; elisp-lite: the Racket API.
;;
;;   (el-eval-string "(+ 1 2)")        evaluate source text, returning the last value
;;   (el-eval '(+ 1 2))                evaluate one form given as data
;;   (el-load "path/to/file.el")       load a file
;;   (el-call 's-snake-case "fooBar")  call a function by name (or pass a procedure)
;;   (el-function 's-trim)             look up a function: a Racket procedure or #f
;;
;; Elisp values are Racket values: see README.md for the mapping.

(require racket/runtime-path
         racket/port
         "core.rkt"
         "read.rkt"
         "print.rkt"
         "regexp.rkt"
         "compile.rkt"
         "macros.rkt"
         "data.rkt"
         "lists.rkt"
         "strings.rkt"
         "buffer.rkt"
         "editing.rkt"
         "files.rkt"
         "cl.rkt"
         "rx.rkt"
         "time.rkt"
         "ert.rkt"
         "unsupported.rkt")

(provide (protect-out el-eval
                      el-eval-string
                      el-load
                      el-load-string
                      el-run-module
                      el-call
                      el-function
                      el-macro?
                      el-read
                      el-value
                      el-set!
                      el-bound?
                      el->string
                      el-truthy?
                      el-add-load-path!
                      el-signal-message)
         ;; Protected where they are defined (SEC-0082).
         nil
         (struct-out el-signal)
         emacs-regexp->pregexp
         make-temp-buffer
         key->protocol
         ert-tests
         ert-clear-tests!
         run-ert-tests
         (struct-out ert-result))

(define-runtime-path prelude-path "prelude.el")
(define-runtime-path lib-dir "lib")

;; Libraries written in Elisp (lib/, from the manuals): those loaded at start, as Emacs has
;; them preloaded or as part of a feature elisp-lite claims from the start (cl-lib), and
;; those loaded by the first `require' of their feature. A lazy one's text is read now, so
;; that loading it later reads no file (a guarded package may require it).
(define startup-libraries
  '("hooks.el" "struct.el" "seq.el" "subr.el" "keymap.el" "modes.el" "files.el" "minibuffer.el" "simple.el"))
(define lazy-libraries '((ert-x . "ert-x.el") (map . "map.el") (thingatpt . "thingatpt.el")))
(define lazy-texts
  (for/list ([entry (in-list lazy-libraries)])
    (define path (build-path lib-dir (cdr entry)))
    (list (car entry) (path->string path) (call-with-input-file path port->string))))

;; Errors leave the Racket API as `el-signal` exceptions: an uncaught `throw` becomes a no-catch
;; error, and a Racket exception raised inside a primitive is converted to its Elisp condition.
;;
;; The nesting counter and the active catches are left as found however the code exits: a
;; break (`C-g`) unwinds through the `dynamic-wind`. A thread killed outright runs no unwind,
;; so an entry that is not inside Elisp already (`elisp-running` is #f) starts from no depth
;; and no catches whatever an ended thread left (spec/lisp/elisp-lite.md#R105).
;; See spec/lisp/elisp-lite#R105.
(define elisp-running (make-parameter #f))
(define-syntax-rule (at-toplevel body ...)
  (let* ([outermost? (not (elisp-running))]
         [depth (if outermost? 0 (get-eval-depth))]
         [catches (if outermost? '() (get-active-catches))]
         [restore! (lambda ()
                     (set-active-catches! catches)
                     (set-eval-depth! depth))])
    (when outermost? (restore!))
    (with-handlers ([el-throw? (lambda (e)
                                 (restore!)
                                 (signal 'no-catch (list (el-throw-tag e) (el-throw-value e))))]
                    [exn:fail?
                     (lambda (e)
                       (restore!)
                       (cond [(el-signal? e) (raise e)]
                             [else
                              (define-values (sym data) (exn->condition e))
                              (raise (el-signal (exn-message e) (exn-continuation-marks e) sym data))]))])
      (parameterize ([elisp-running #t])
        (dynamic-wind void
                      (lambda () (call-with-some-current-buffer (lambda () body ...)))
                      restore!)))))

(define (el-eval-datum form) (at-toplevel (el-eval-toplevel form)))

;; Evaluate every form in `text`; returns the value of the last one.
(define (el-load-string text #:file [file #f] #:line [line 1])
  (define forms (el-read-all text #:line line))
  (at-toplevel
   (parameterize ([current-load-file (or file (current-load-file))])
     (for/fold ([result '()]) ([form (in-list forms)])
       (el-eval-toplevel form)))))

(define (el-eval-string text) (el-load-string text))

(define (el-load path)
  (at-toplevel (load-file! (if (path? path) (path->string path) path))))

;; Entry point for `#lang elisp-lite` modules.
(define (el-run-module text source line)
  (define file (cond [(path? source) (path->string source)]
                     [(string? source) source]
                     [else #f]))
  (define cell (sym-cell 'load-file-name))
  (with-dynamic ([cell (or file '())])
    (el-load-string text #:file file #:line line))
  (void))

(define (el-function name)
  (define f (indirect-function name))
  (cond [(procedure? f) f]
        [(and (pair? f) (eq? (car f) 'lambda)) (resolve-function f)]
        [else #f]))

(define (el-macro? name) (macro-object? (indirect-function name)))

(define (el-call f . args)
  (at-toplevel (apply (resolve-function f) args)))

(define (el-read text)
  (define-values (v end) (el-read-from-string text 0))
  v)

(define (el-value sym) (el-symbol-value sym))
(define (el-set! sym v) (el-set sym v))
(define (el-bound? sym) (not (eq? (cell-value (sym-cell sym)) unbound)))
(define (el->string v) (prin1-to-string v))
(define (el-truthy? v) (truthy? v))
(define (el-signal-message e) (exn-message e))

(define (el-add-load-path! dir)
  (define c (sym-cell 'load-path))
  (define d (if (path? dir) (path->string dir) dir))
  (unless (member d (cell-value c))
    (set-cell-value! c (cons d (cell-value c)))))

(define el-eval el-eval-datum)

;; File name helpers Elisp code needs to find its libraries (more in files.rkt).
;; The directory part is everything up to the last slash, the rest is the nondirectory part.
(define (last-slash name)
  (for/last ([c (in-string name)] [i (in-naturals)] #:when (char=? c #\/)) i))
(defprim (file-name-directory name)
  (unless (string? name) (signal 'wrong-type-argument (list 'stringp name)))
  (define i (last-slash name))
  (if i (substring name 0 (add1 i)) '()))
(defprim (file-name-nondirectory name)
  (unless (string? name) (signal 'wrong-type-argument (list 'stringp name)))
  (define i (last-slash name))
  (if i (substring name (add1 i)) name))
(defprim (file-name-sans-extension name) (regexp-replace #rx"[.][^./]*$" name ""))
(defprim (file-name-extension name . _)
  (define m (regexp-match #rx"[.]([^./]*)$" name))
  (if m (cadr m) '()))
(defprim (file-name-concat . parts)
  (path->string (apply build-path (filter string? parts))))
(defprim (load-file path) (load-file! path))
(defprim (locate-library name . _) (or (find-library name) '()))

(void (el-load prelude-path))
(for ([f (in-list startup-libraries)]) (el-load (build-path lib-dir f)))
(for ([entry (in-list lazy-texts)])
  (hash-set! lazy-features (car entry)
             (lambda () (el-load-string (caddr entry) #:file (cadr entry)))))

(module+ test
  (require rackunit)
  (check-equal? (el-eval-string "(+ 1 2)") 3)
  (check-equal? (el-eval '(car (quote (a b)))) 'a)
  (check-equal? (el-call 'concat "a" "b") "ab")
  (check-true (procedure? (el-function 'car)))
  (check-false (el-function 'no-such-function-anywhere))
  (check-equal? (el->string (el-read "(a . \"b\")")) "(a . \"b\")")
  (check-exn el-signal? (lambda () (el-eval-string "(no-such-function-anywhere)")))
  (check-exn el-signal? (lambda () (el-eval-string "(throw 'nowhere 1)"))))
