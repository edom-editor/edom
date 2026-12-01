#lang racket/base
;; Loading the third-party libraries from third_party/ and running their own test suites.

(require racket/runtime-path
         racket/list
         racket/string
         racket/file
         racket/path
         "main.rkt"
         "read.rkt"
         "out-of-scope.rkt"
         (only-in "compile.rkt" special-form?)
         "analyze.rkt")

(provide (protect-out repo-root
         third-party-dir
         library-available?
         suite-libraries
         load-only-libraries
         try-load-library
         (struct-out load-report)
         library-version
         load-library!
         run-library-suite
         (struct-out suite-summary)
         print-summary))

(define-runtime-path here ".")

;; The repository root: $EDOM_ROOT, or two directories above this file.
(define (repo-root)
  (define env (getenv "EDOM_ROOT"))
  (if (and env (directory-exists? env))
      (simplify-path (path->complete-path env))
      (simplify-path (build-path here 'up 'up))))

(define (third-party-dir name) (build-path (repo-root) "third_party" name))

;; A suite: the third_party/ directory it is fetched into, the features its library
;; provides (none for a suite of elisp-lite's own built-ins), the other suites whose
;; libraries it needs, and its test files, relative to the directory.
(struct spec (name dir features deps files))

(define (emacs-suite lib)
  (spec lib "emacs" '() '() (list (format "test/lisp/emacs-lisp/~a-tests.el" lib))))

(define specs
  (append
   (list
    (spec "s" "s" '(s) '() '("dev/examples-to-tests.el" "dev/examples.el"))
    (spec "dash" "dash" '(dash) '() '("dev/dash-defs.el" "dev/examples.el"))
    (spec "f" "f" '(f) '("s" "dash")
          '("test/test-helper.el" "test/f-destructive-test.el" "test/f-io-test.el"
            "test/f-misc-test.el" "test/f-paths-test.el" "test/f-predicates-test.el"
            "test/f-stats-test.el"))
    (spec "ht" "ht" '(ht) '("dash") '("test/ht-test.el"))
    (spec "string-inflection" "string-inflection" '(string-inflection) '()
          '("test/string-inflection-test.el"))
    (spec "move-text" "move-text" '(move-text) '() '("move-text-tests.el"))
    ;; The coverage corpus (decision 0105).
    (spec "compat" "compat" '(compat) '() '("compat-tests.el"))
    (spec "ts" "ts" '(ts) '("s" "dash") '("test/test.el"))
    (spec "xr" "xr" '(xr) '() '("xr-test.el"))
    (spec "yaml" "yaml" '(yaml) '() '("yaml-tests.el"))
    (spec "cond-let" "cond-let" '(cond-let) '("compat") '("cond-let-tests.el"))
    (spec "llama" "llama" '(llama) '("compat") '("llama-tests.el"))
    ;; Step 13 of the package model (decision 0192): the upstream packages that would
    ;; replace edom-wgrep and edom-envrc, run against their own suites.
    (spec "wgrep" "wgrep" '(wgrep) '("s" "dash") '("wgrep-test.el"))
    (spec "envrc" "envrc" '(envrc) '() '("envrc-tests.el")))
   ;; GNU Emacs 30.1's suites for libraries elisp-lite provides itself.
   (map emacs-suite '("seq" "map" "pcase" "subr-x" "cl-lib" "cl-seq" "cl-extra" "gv"))
   ;; The gate suites of C-22: GNU Emacs 30.1's tests of the primitives (test/src) and of
   ;; the preloaded libraries (test/lisp) the manual documents.
   (for/list ([lib (in-list '("buffer" "editfns" "textprop" "marker" "search" "syntax" "fns"
                              "data" "keymap" "minibuf" "casefiddle"))])
     (spec lib "emacs" '() '() (list (format "test/src/~a-tests.el" lib))))
   (for/list ([lib (in-list '("subr" "simple" "minibuffer" "files" "thingatpt"))])
     (spec lib "emacs" '() '() (list (format "test/lisp/~a-tests.el" lib))))
   (list (emacs-suite "cl-generic")
         (spec "eieio" "emacs" '() '()
               '("test/lisp/emacs-lisp/eieio-tests/eieio-tests.el"
                 "test/lisp/emacs-lisp/eieio-tests/eieio-test-methodinvoke.el")))))

;; Libraries that are only loaded, not tested (they have no suite of their own): how far
;; they get, and what they call that elisp-lite lacks.
(define load-only-specs
  (list (spec "orderless" "orderless" '(orderless) '("compat") '())
        ;; Staged for C-22: A, then B.
        (spec "markdown-mode" "markdown-mode" '(markdown-mode) '() '())
        (spec "rainbow-delimiters" "rainbow-delimiters" '(rainbow-delimiters) '() '())
        (spec "hl-todo" "hl-todo" '(hl-todo) '("compat") '())
        (spec "which-key" "which-key" '(which-key) '() '())
        (spec "marginalia" "marginalia" '(marginalia) '("compat") '())
        (spec "consult" "consult" '(consult) '("compat") '())
        (spec "embark" "embark" '(embark) '("compat") '())
        (spec "cape" "cape" '(cape) '("compat") '())
        (spec "transient" "transient" '(transient) '("compat" "cond-let" "llama") '())
        (spec "magit-section" "magit-section" '(magit-section)
              '("compat" "cond-let" "llama" "transient") '())
        (spec "yasnippet" "yasnippet" '(yasnippet) '() '())
        (spec "smartparens" "smartparens" '(smartparens) '("dash") '())
        (spec "avy" "avy" '(avy) '() '())
        (spec "expand-region" "expand-region" '(expand-region) '() '())))

(define (find-spec name)
  (or (findf (lambda (s) (equal? (spec-name s) name)) (append specs load-only-specs))
      (error 'run-library-suite "unknown library ~a" name)))

(define (spec-root s) (third-party-dir (spec-dir s)))

;; The files a suite needs: its library's (NAME.el, or lisp/NAME.el) and its tests.
(define (library-file name)
  (define s (find-spec name))
  (and (pair? (spec-features s))
       (let ([top (build-path (spec-root s) (string-append name ".el"))]
             [lisp (build-path (spec-root s) "lisp" (string-append name ".el"))])
         (if (file-exists? lisp) lisp top))))

(define (library-available? name)
  (define s (find-spec name))
  (define lib (library-file name))
  (and (or (not lib) (file-exists? lib))
       (andmap file-exists? (suite-files name))
       (andmap library-available? (spec-deps s))))

(define (library-version name)
  (define f (build-path (spec-root (find-spec name)) "VERSION"))
  (if (file-exists? f) (string-trim (file->string f)) "unknown"))

;; Load NAME's library from third_party/ (once) and put its directories on load-path.
(define (load-library! name)
  (define s (find-spec name))
  (define lib (library-file name))
  (when (and lib (not (file-exists? lib)))
    (error 'load-library!
           "~a not found; run `nix develop -c scripts/fetch-elisp.sh` first" lib))
  (for ([sub (in-list '(same "dev" "lisp" "test"))])
    (define d (simplify-path (build-path (spec-root s) sub)))
    (when (directory-exists? d) (el-add-load-path! d)))
  (for ([dep (in-list (spec-deps s))]) (load-library! dep))
  (for ([f (in-list (spec-features s))]) (el-call 'require f)))

;; Only whitespace and comments after `pos`.
(define (blank-after? text pos)
  (let loop ([i pos] [comment? #f])
    (cond [(>= i (string-length text)) #t]
          [else
           (define c (string-ref text i))
           (cond [comment? (loop (add1 i) (not (char=? c #\newline)))]
                 [(char=? c #\;) (loop (add1 i) #t)]
                 [(char-whitespace? c) (loop (add1 i) #f)]
                 [else #f])])))

(define (suite-files name)
  (define s (find-spec name))
  (for/list ([f (in-list (spec-files s))]) (build-path (spec-root s) f)))

;; The libraries with a suite, in the order their suites are reported.
(define suite-libraries (map spec-name specs))
(define load-only-libraries (map spec-name load-only-specs))

;; pass/fail/out-of-scope are lists of ert-result; load-errors are strings describing top-level
;; forms of the suite that failed to load.
(struct suite-summary (library version results pass fail out-of-scope load-errors load-seconds
                               run-seconds))

;; Evaluate a top-level form of a test file. If it fails, report it and evaluate its subforms
;; one at a time so one bad group does not hide the tests around it.
(define (eval-suite-form! form report!)
  (with-handlers ([exn:fail?
                   (lambda (e)
                     (cond
                       [(and (pair? form) (eq? (car form) 'def-example-group))
                        (for ([sub (in-list (cdr form))] #:when (pair? sub))
                          (with-handlers ([exn:fail?
                                           (lambda (e2)
                                             (report! (format "~a: ~a"
                                                              (if (pair? (cdr sub)) (cadr sub) sub)
                                                              (exn-message e2))))])
                            (el-eval sub)))]
                       ;; A test that does not even load still counts, as a failure.
                       [(and (pair? form) (memq (car form) '(ert-deftest ert-deftest-async)) (pair? (cdr form)))
                        (define msg (exn-message e))
                        (report! (format "~a: ~a" (cadr form) msg))
                        (el-eval `(ert-deftest ,(cadr form) () (error "Failed to load: %s" ,msg)))]
                       [else (report! (format "~a: ~a"
                                              (let ([s (el->string form)])
                                                (if (> (string-length s) 60) (substring s 0 60) s))
                                              (exn-message e)))]))])
    ;; A suite file that runs itself at the end (`ert-run-tests-batch') is run by the harness.
    (unless (and (pair? form) (memq (car form) '(ert-run-tests-batch ert-run-tests-batch-and-exit)))
      (el-eval form))))

;; What a suite needs before its files load, as the test runner it was written for
;; provides it. f.el's tests work in a playground below `f-test/test-path` (ert-runner sets
;; it to the test directory); here it is a fresh temporary directory, so that nothing is
;; written next to the fetched sources.
;; Environment variables a suite's tests assume. ts.el's tests hard-code the offsets of
;; America/Chicago, its author's zone, for local times.
(define (suite-environment name)
  (case name
    [("ts") '(("TZ" . "America/Chicago"))]
    [else '()]))

(define (prepare-suite! name)
  (case name
    [("f")
     ;; With its links resolved (macOS's /var is a link), as f-canonical would give it.
     (define dir (normalize-path (make-temporary-directory "elisp-lite-f-~a")))
     (el-set! 'f-test/test-path (path->string dir))
     (el-eval '(defvar f-test/test-path))]
    [else (void)]))

;; Load the library and its test files, then run every ERT test they define.
(define (run-library-suite name #:timeout [timeout 10] #:on-result [on-result void])
  (define load-errors '())
  (define (report! msg) (set! load-errors (cons msg load-errors)))
  (ert-clear-tests!)
  (define saved-env
    (for/list ([e (in-list (suite-environment name))])
      (begin0 (cons (car e) (getenv (car e))) (putenv (car e) (cdr e)))))
  (define t0 (current-inexact-milliseconds))
  ;; A library that fails to load still has its tests run: they fail, and are counted.
  (with-handlers ([exn:fail? (lambda (e) (report! (format "loading ~a: ~a" name (exn-message e))))])
    (load-library! name))
  (prepare-suite! name)
  (define t1 (current-inexact-milliseconds))
  (for ([file (in-list (suite-files name))])
    ;; Form by form, so that a form the reader rejects ends only the rest of its file.
    (define text (file->string file))
    (define shorthands (file-shorthands text))
    ;; As while `load' reads it (macroexp-file-name, ert-resource-directory).
    (el-set! 'load-file-name (path->string file))
    (let loop ([pos 0])
      (define next
        (with-handlers ([exn:fail?
                         (lambda (e)
                           (report! (format "~a: read error after offset ~a: ~a"
                                            (file-name-from-path file) pos (exn-message e)))
                           #f)])
          (define-values (form end)
            (parameterize ([current-shorthands shorthands]) (el-read-from-string text pos)))
          (eval-suite-form! form report!)
          end))
      (when (and next (not (blank-after? text next)))
        (loop next))))
  (el-set! 'load-file-name '())
  (define t2 (current-inexact-milliseconds))
  (define results (run-ert-tests #:timeout timeout #:on-result on-result))
  (define t3 (current-inexact-milliseconds))
  (for ([e (in-list saved-env)])
    (if (cdr e) (putenv (car e) (cdr e)) (environment-variables-set! (current-environment-variables)
                                                                      (string->bytes/utf-8 (car e)) #f)))
  (define oos (out-of-scope-tests name))
  (define-values (pass not-pass) (partition (lambda (r) (eq? (ert-result-status r) 'pass)) results))
  (define-values (out fail)
    (partition (lambda (r) (or (assq (ert-result-name r) oos) (expensive? r))) not-pass))
  (ert-clear-tests!)
  (suite-summary name (library-version name) results pass fail out (reverse load-errors)
                 (/ (- t1 t0) 1000.0) (/ (- t3 t2) 1000.0)))

;; Tests tagged :expensive-test are left out, as Emacs's own test run leaves them out.
(define (expensive? r)
  (and (eq? (ert-result-status r) 'skip)
       (regexp-match? #rx"^tagged :expensive-test" (ert-result-message r))))

(define (print-summary s [out (current-output-port)])
  (define total (length (suite-summary-results s)))
  (define pass (length (suite-summary-pass s)))
  (fprintf out "~a ~a: ~a tests, ~a pass, ~a fail, ~a out-of-scope, pass rate ~a%\n"
           (suite-summary-library s)
           (suite-summary-version s)
           total
           pass
           (length (suite-summary-fail s))
           (length (suite-summary-out-of-scope s))
           (if (zero? total) "0.0" (real->decimal-string (* 100.0 (/ pass total)) 1))))

;; ---------------------------------------------------------------------------------------------
;; Libraries that are only loaded

;; error is #f when it loaded, else the message; missing is a sorted list of (function .
;; callers) its code calls that elisp-lite does not have and it does not guard with `fboundp`.
(struct load-report (library version error missing seconds))

(define (try-load-library name)
  (define t0 (current-inexact-milliseconds))
  (define err
    (with-handlers ([exn:fail? exn-message])
      (load-library! name)
      #f))
  (define t1 (current-inexact-milliseconds))
  (define forms
    (with-handlers ([exn:fail? (lambda (e) '())])
      (el-read-all (file->string (library-file name)))))
  (define guards (fboundp-guards forms))
  ;; What the file defines itself is not missing, even when it stopped loading before it.
  (define own (make-hasheq))
  (let walk ([x forms])
    (when (pair? x)
      (when (and (symbol? (car x)) (pair? (cdr x)) (symbol? (cadr x))
                 (regexp-match? #rx"^(cl-)?def" (symbol->string (car x))))
        (hash-set! own (cadr x) #t))
      (walk (car x))
      (walk (cdr x))))
  (define missing
    (sort (for/list ([(sym where) (in-hash (file-calls forms))]
                     #:unless (or (el-function sym) (el-macro? sym) (special-form? sym)
                                  (hash-ref guards sym #f) (hash-ref own sym #f)))
            (cons sym (reverse where)))
          symbol<? #:key car))
  (load-report name (library-version name) err missing (/ (- t1 t0) 1000.0)))
