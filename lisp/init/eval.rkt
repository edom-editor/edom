#lang racket/base
;; Evaluating control Lisp from a buffer, and describe-variable: the Lisp half
;; (decision 0040; the core half is core/src/eval.rs).
;;
;; `control-eval` is what eval-region, eval-buffer, eval-last-sexp and eval-expression hand
;; their text to, as the invoke's arguments: (WHAT TEXT FILE NAME LINE). The forms are read
;; with the buffer's file and lines as their source, then evaluated one after another at
;; the top level of one namespace with the control language, which lives as long as the
;; runtime: `define-command`, `leader` and settings act as in an init file, and what one
;; evaluation defines the next sees. The result, or the error with its file and line, is
;; said in the echo area and *Messages*.
;;
;; - Nothing but the control language: no `#lang` or `#reader` in the text, and `require`
;;   loads only files of the owner's configuration directory that the host checked (and
;;   that still hash so). A file loaded already is imported as it is, not run again.
;; - It runs only for a key, `M-x` or a prompt the owner answered: an invoke that serves a
;;   Lisp command's `run-command` is refused.
;; - Forms evaluated from a file of the owner's directory run as the owner's init file's
;;   package (what it requires does too, SEC-0071); others as edom's own Lisp.
;;
;; `control-eval-register` is the Lisp half of Vim's expression register (`"=`, `@=`,
;; `C-r =`, spec/input/evil.md#R144): the core read the expression in an owner-only prompt
;; and hands it here with a number it chose, (NONCE TEXT); its value, as text, goes back to
;; the core by `evil-expression-value` with the same number, or why it failed.
;;
;; `control-describe-variable` lists the control Lisp's variables (runtime/variables.rkt),
;; the core's settings (which the core passes) and the packages' settings, reads one with
;; `minibuffer-read` (as `completing-read`, decision 0075), and describes it.

(require racket/list
         (only-in racket/path normalize-path)
         racket/string
         runtime/api
         runtime/client
         runtime/error
         runtime/owner
         runtime/package
         runtime/source-path
         runtime/variables
         runtime/wire)

(provide (protect-out control-eval-text
                      expression-value
                      describe-variable-text))

(define here (source-file-string (variable-reference->module-source (#%variable-reference))))

;; ---------------------------------------------------------------------------------------------
;; The namespace

(define-namespace-anchor anchor)

;; One namespace for the whole session, sharing the runtime's module instances (so the
;; control language's commands and keys are the runtime's).
;; A guarded package's forms are evaluated in a namespace of its own: in the owner's, they
;; could redefine what the owner's next evaluation calls (spec/lisp/runtime.md#R96).
(define namespaces (make-hash))

(define (control-namespace [package #f])
  (define key (and (package-guarded? package) package))
  (or (hash-ref namespaces key #f)
      (let ([ns (namespace-anchor->empty-namespace anchor)])
        (parameterize ([current-namespace ns])
          (namespace-require 'control))
        (hash-set! namespaces key ns)
        ns)))

;; ---------------------------------------------------------------------------------------------
;; Reading

;; The text with a `#lang control` line at its start blanked, so that positions and lines
;; stay. Another language is refused.
(define (blank-lang-line text)
  (define m (regexp-match-positions #rx"^#lang[^\n]*" text))
  (cond
    [(not m) text]
    [(equal? (string-trim (substring text 0 (cdar m))) "#lang control")
     (string-append (make-string (cdar m) #\space) (substring text (cdar m)))]
    [else
     (error 'eval "~a: only the control Lisp (#lang control) is evaluated"
            (substring text 0 (cdar m)))]))

;; Every form of `text`, as syntax with `source` and lines from `line`.
(define (read-forms text source line)
  (define in (open-input-string (blank-lang-line text)))
  (port-count-lines! in)
  (set-port-next-location! in line 0 1)
  (parameterize ([read-accept-reader #f]
                 [read-accept-lang #f])
    (let loop ([forms '()])
      (define stx (read-syntax source in))
      (if (eof-object? stx)
          (reverse forms)
          (loop (cons stx forms))))))

;; ---------------------------------------------------------------------------------------------
;; Requiring

;; Whether `mp` names a module by file rather than by collection.
(define (by-file? mp)
  (cond
    [(or (string? mp) (path? mp)) #t]
    [(and (pair? mp) (memq (car mp) '(file submod)) (pair? (cdr mp))) (by-file? (cadr mp))]
    [else #f]))

(define (resolved-file r)
  (define name (and r (resolved-module-path-name r)))
  (cond
    [(path? name) name]
    [(and (pair? name) (path? (car name))) (car name)]
    [else #f]))

;; The module name resolver while forms are evaluated: a `require` by file at the top
;; level is resolved without loading first, and loads only a file of the owner's directory.
(define (guarded-resolver base)
  (case-lambda
    [(r ns) (base r ns)]
    [(mp source stx load?)
     (when (and (not source) (by-file? mp))
       (define to (resolved-file (base mp source stx #f)))
       (unless (and to (owner-file? to))
         (error 'require
                "evaluated code requires only files of the owner's configuration directory (~~/.edom), not ~a"
                mp)))
     (base mp source stx load?)]))

;; ---------------------------------------------------------------------------------------------
;; Saying things

(define max-shown 1000)

(define (clip text)
  (if (> (string-length text) max-shown)
      (string-append (substring text 0 max-shown) "...")
      text))

;; Values as the REPL prints them.
(define (values-text vals)
  (cond
    [(null? vals) "no values"]
    [else (clip (string-join (for/list ([v (in-list vals)]) (format "~v" v)) " "))]))

;; The file name of a path string, or the buffer's name.
(define (short-name file)
  (cond
    [(and (string? file) (absolute-path? file))
     (define-values (_dir name _d?) (split-path file))
     (path->string name)]
    [else (format "~a" file)]))

;; What an error says, without the full path Racket puts in front of read and syntax
;; errors.
(define (error-text e source)
  (define message (raised-text e))
  (define full (format "~a" source))
  (if (string-prefix? message full)
      (regexp-replace #rx"^[^ ]*: " message "")
      message))

;; The line of `e` in `source`, if Racket says one.
(define (error-line e source)
  (and (exn:srclocs? e)
       (for/first ([loc (in-list ((exn:srclocs-accessor e) e))]
                   #:when (and (equal? (srcloc-source loc) source) (srcloc-line loc)))
         (srcloc-line loc))))

;; ---------------------------------------------------------------------------------------------
;; Evaluating

;; The package the owner's init file loaded as, if there is an owner's directory.
(define (owner-init-package)
  (and owner-dir (source-file-string (build-path owner-dir "init.rkt"))))

(define (resolve file)
  (with-handlers ([exn:fail? (lambda (e) (simplify-path (path->complete-path file)))])
    (normalize-path file)))

;; Evaluate `text` (from `file`, a path string or #f, of the buffer `name`, starting on
;; `line`) and return what to say. Raises exn:fail:edom with kind "eval-error" and the
;; file and line in its message when something fails; forms before it stay evaluated.
(define (control-eval-text what text file name line)
  (define real (and file (resolve file)))
  (define source (or real name))
  (define shown (short-name (if real (path->string real) name)))
  (define at line)
  (define (fail e)
    (define where (or (error-line e source) at))
    (raise (exn:fail:edom (format "~a:~a: ~a" shown where (error-text e source))
                          (current-continuation-marks)
                          "eval-error")))
  (define forms
    (with-handlers ([(lambda (v) (not (exn:break? v))) fail])
      (read-forms text source line)))
  (when (null? forms)
    (raise-edom-error "eval-error" "~a:~a: nothing to evaluate" shown line))
  (define package
    (if (and real (owner-file? real)) (or (owner-init-package) (current-package)) (current-package)))
  (define ns (control-namespace package))
  (define dir
    (and real (let-values ([(base _n _d) (split-path real)]) (and (path? base) base))))
  (define file-string (if real (path->string real) name))
  ;; The values are printed as the package the forms ran as (SEC-0081).
  (define shown-values
    (with-handlers ([(lambda (v) (not (exn:break? v))) fail])
      (call-as-package
       package
       (lambda ()
         (parameterize ([current-namespace ns]
                        [current-load-relative-directory dir]
                        [current-module-name-resolver
                         (guarded-resolver (current-module-name-resolver))])
           (define last-values
             (for/last ([stx (in-list forms)])
               (set! at (or (syntax-line stx) at))
               (begin0 (call-with-values (lambda () (eval (namespace-syntax-introduce stx))) list)
                 (note-definition! stx ns file-string package))))
           (if (andmap void? last-values) #f (values-text last-values)))))))
  (unless (or (not shown-values) (string? shown-values))
    (raise-edom-error "eval-error" "~a:~a: the value could not be printed" shown at))
  (define n (length forms))
  (cond
    [(member what '("sexp" "expression"))
     (format "=> ~a" (if shown-values shown-values "#<void>"))]
    [else
     (format "Evaluated ~a form~a of ~a~a" n (if (= n 1) "" "s") shown
             (if shown-values (format " => ~a" shown-values) ""))]))

;; Note `(define NAME EXPR ["doc"])` as a variable.
(define (note-definition! stx ns file package)
  (define d (syntax->datum stx))
  (when (and (list? d) (eq? (car d) 'define) (pair? (cdr d)) (symbol? (cadr d))
             (or (= (length d) 3) (and (= (length d) 4) (string? (cadddr d)))))
    (define sym (cadr d))
    (note-variable! (symbol->string sym) file (or (syntax-line stx) 1) package
                    (lambda () (namespace-variable-value sym #t #f ns))
                    (and (= (length d) 4) (cadddr d)))))

;; Whether the running invoke serves a Lisp command's `run-command`.
(define (for-a-lisp-command?)
  (define inv (current-invoke))
  (and inv (let ([r (invoke-request inv)]) (and r (not (null? r))))))

(define (control-eval)
  (when (for-a-lisp-command?)
    (raise-edom-error "effect-denied"
                      "control-eval runs only from a key or M-x, not for a Lisp command"))
  (define args (current-invoke-args))
  (unless (and (= (length args) 5)
               (string? (first args))
               (string? (second args))
               (or (string? (third args)) (null? (third args)))
               (string? (fourth args))
               (exact-positive-integer? (fifth args)))
    (raise-edom-error "bad-input"
                      "control-eval takes what, the text, the file, the buffer and the line; eval-region, eval-buffer, eval-last-sexp and eval-expression run it"))
  (define file (and (string? (third args)) (third args)))
  (show-message
   (control-eval-text (first args) (second args) file (fourth args) (fifth args))))

;; ---------------------------------------------------------------------------------------------
;; The expression register

;; The most a value is, as UTF-8 (spec/input/evil.md#R146).
(define value-max (* 64 1024))

;; A value as the register's text: a string as it is, a character as itself, nothing for
;; void, any other value as `display` prints it; several values separated by spaces.
(define (register-text vals)
  (define (one v)
    (cond
      [(string? v) v]
      [(char? v) (string v)]
      [(void? v) ""]
      [else (format "~a" v)]))
  (string-join (map one vals) " "))

;; The value of the forms of `text`, evaluated as `eval-expression` evaluates them, as the
;; register's text. Raises exn:fail:edom ("eval-error") when they fail or the value is
;; longer than `value-max` bytes.
(define (expression-value text)
  (define forms
    (with-handlers ([exn:fail? (lambda (e)
                                 (raise-edom-error "eval-error" "~a" (error-text e "expression")))])
      (read-forms text "expression" 1)))
  (when (null? forms)
    (raise-edom-error "eval-error" "nothing to evaluate"))
  (define package (current-package))
  (define ns (control-namespace package))
  (define value
    (with-handlers ([(lambda (v) (and (exn:fail? v) (not (exn:fail:edom? v))))
                     (lambda (e) (raise-edom-error "eval-error" "~a" (error-text e "expression")))])
      ;; Printed as the package the forms ran as (SEC-0081).
      (call-as-package
       package
       (lambda ()
         (parameterize ([current-namespace ns]
                        [current-module-name-resolver
                         (guarded-resolver (current-module-name-resolver))])
           (register-text
            (for/last ([stx (in-list forms)])
              (call-with-values (lambda () (eval (namespace-syntax-introduce stx))) list))))))))
  (unless (string? value)
    (raise-edom-error "eval-error" "the value could not be printed"))
  (when (> (bytes-length (string->bytes/utf-8 value)) value-max)
    (raise-edom-error "eval-error" "the value is longer than 64 KiB"))
  value)

(define (control-eval-register)
  (when (for-a-lisp-command?)
    (raise-edom-error "effect-denied"
                      "control-eval-register runs only from a key, not for a Lisp command"))
  (define args (current-invoke-args))
  (unless (and (= (length args) 2)
               (exact-nonnegative-integer? (first args))
               (string? (second args)))
    (raise-edom-error "bad-input"
                      "control-eval-register takes a number and the expression; \"=, @= and C-r = run it"))
  (define nonce (first args))
  (define-values (value failure)
    (with-handlers ([exn:fail? (lambda (e) (values #f (error-text e "expression")))])
      (values (expression-value (second args)) #f)))
  (if failure
      (run-command "evil-expression-value" nonce '() failure)
      (run-command "evil-expression-value" nonce value)))

;; ---------------------------------------------------------------------------------------------
;; describe-variable

;; The value of variable `v` as the REPL prints it.
(define (variable-value-text v)
  (with-handlers ([(lambda (x) (not (exn:break? x)))
                   (lambda (e) (format "not set (~a)" (error-text e "")))])
    ;; Read and printed as the package that defined it (SEC-0081).
    (define text
      (call-as-package (variable-package v)
                       (lambda () (string->immutable-string (clip (format "~v" ((variable-value v))))))))
    (if (string? text) text "a value that does not print")))

;; What describe-variable says about the control Lisp variable `name` in one line, or #f if
;; there is none.
(define (describe-variable-text name)
  (define v (lookup-variable name))
  (and v
       (let ([value (variable-value-text v)])
         (format "~a is a variable of the control Lisp, defined at ~a:~a~a. Value: ~a"
                 name
                 (short-name (variable-file v))
                 (variable-line v)
                 (if (variable-package v) (format " (package ~a)" (variable-package v)) "")
                 value))))

;; The packages' settings, as ("PACKAGE-SETTING" annotation).
(define (setting-candidates)
  (with-handlers ([exn:fail? (lambda (e) '())])
    ;; A Lisp package's settings are the core's by name, which the core passes.
    (for*/list ([p (in-list (package-list))]
                #:when (equal? (second p) "native")
                [s (in-list (list-ref p 4))])
      (list (format "~a-~a" (first p) (first s)) (format "setting of the package ~a" (first p))))))

(define (control-describe-variable)
  (define args (current-invoke-args))
  ;; Without a name, the core passes #f and its own settings as candidates (decision 0053).
  (define core-settings
    (if (and (= (length args) 2) (not (car args)) (list? (cadr args))) (cadr args) '()))
  (cond
    [(and (pair? args) (string? (car args)))
     (define name (car args))
     (define v (lookup-variable name))
     (cond
       ;; In *Help* (decision 0055).
       [v (run-command "describe-lisp-variable" name (short-name (variable-file v)) (variable-line v)
                       (or (variable-package v) '()) (variable-value-text v)
                       (or (variable-doc v) '()))]
       ;; A package's setting, PACKAGE-NAME (decision 0133): the core finds the package.
       [else
        (with-handlers ([exn:fail? (lambda (e)
                                     (show-message (format "~a is not a variable of the control Lisp or a setting" name)))])
          (run-command "describe-package-setting" "" name))])]
    [else
     (define variables
       (for/list ([name (in-list (variable-names))])
         (define v (lookup-variable name))
         (list name (format "~a:~a" (short-name (variable-file v)) (variable-line v)))))
     (define name
       (minibuffer-read "Describe variable: "
                        #:candidates (append variables core-settings (setting-candidates))
                        #:require-match? #t #:category "variable" #:history "variable"))
     (run-command "describe-variable" name)]))

;; ---------------------------------------------------------------------------------------------
;; describe-function and describe-symbol (decision 0079)

;; Describe NAME, a function of the control Lisp (or for describe-symbol a variable of it),
;; in *Help*; #f when it is neither.
(define (describe-lisp-symbol what name)
  (define f (lookup-function name))
  (define v (and (equal? what "symbol") (lookup-variable name)))
  (cond
    [f (run-command "describe-lisp-function" name (short-name (function-info-file f))
                    (function-info-line f) (or (function-info-package f) '())
                    (function-info-arglist f) (or (function-info-doc f) '()))
       #t]
    [v (run-command "describe-variable" name) #t]
    [else #f]))

(define (control-describe-symbol)
  (define args (current-invoke-args))
  (define what (if (and (pair? args) (equal? (car args) "symbol")) "symbol" "function"))
  (cond
    ;; describe-symbol: every facet of the name (decision 0098), the core's and these.
    [(and (>= (length args) 2) (string? (cadr args)) (equal? what "symbol"))
     (define name (cadr args))
     (define f (lookup-function name))
     (define v (lookup-variable name))
     (run-command "describe-lisp-symbol" name
                  (if f
                      (list (short-name (function-info-file f)) (function-info-line f)
                            (or (function-info-package f) '()) (function-info-arglist f)
                            (or (function-info-doc f) '()))
                      '())
                  (if v
                      (list (short-name (variable-file v)) (variable-line v)
                            (or (variable-package v) '()) (variable-value-text v)
                            (or (variable-doc v) '()))
                      '()))]
    [(and (>= (length args) 2) (string? (cadr args)))
     (define name (cadr args))
     (unless (describe-lisp-symbol what name)
       (show-message (format "~a is not a ~a" name
                             (if (equal? what "symbol") "command, function, setting or variable"
                                 "command or a function of the control Lisp"))))]
    [else
     ;; The core passes its commands (and for describe-symbol its settings and hooks); the
     ;; Lisp's functions and variables join them.
     (define core (if (and (= (length args) 3) (list? (caddr args))) (caddr args) '()))
     (define functions
       (for/list ([name (in-list (function-names))])
         (define f (lookup-function name))
         (list name (format "function, ~a:~a" (short-name (function-info-file f))
                            (function-info-line f)))))
     (define variables
       (if (equal? what "symbol")
           (for/list ([name (in-list (variable-names))])
             (define v (lookup-variable name))
             (list name (format "variable, ~a:~a" (short-name (variable-file v)) (variable-line v))))
           '()))
     (define name
       (minibuffer-read (format "Describe ~a: " what)
                        #:candidates (append core functions variables (if (equal? what "symbol") (setting-candidates) '()))
                        #:require-match? #t #:history what))
     (run-command (string-append "describe-" what) name)]))

;; ---------------------------------------------------------------------------------------------

(register-command! "control-describe-symbol" 'local
                   "Describe a function or a variable of the control Lisp: the Lisp half of describe-function and describe-symbol, which run it."
                   here 1 control-describe-symbol)
(register-command! "control-eval-register" 'external
                   "Evaluate the expression of Vim's expression register and hand its value to the core: \"=, @= and C-r = run it with the text; it is not run by itself."
                   here 1 control-eval-register)
(register-command! "control-eval" 'external
                   "Evaluate control Lisp text in the running session. eval-region, eval-buffer, eval-last-sexp and eval-expression run it with the text; it is not run by itself."
                   here 1 control-eval)
(register-command! "control-describe-variable" 'local
                   "Describe a variable of the control Lisp or a package's setting: the Lisp half of describe-variable, which runs it."
                   here 1 control-describe-variable)
