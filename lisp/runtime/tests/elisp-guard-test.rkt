#lang racket/base
;; SEC-0092: the ways a guarded Elisp package reached the owner's code through data the
;; obarray shares: a macro's pair, an interactive form, a property, the load path, the
;; features, the environment, a file in its own directory loaded by the owner, and a macro
;; of its own used in the owner's code.

(require racket/file
         racket/port
         rackunit
         runtime/package)

;; These packages are written in racket/base: the guard is tested as the sandboxed runtime's
;; second layer, where every language is allowed (spec/lisp/runtime.md#R103).
(set-racket-language-packages! #t)


(define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))
(define el-call (dynamic-require 'elisp-lite/main 'el-call))
(define el-value (dynamic-require 'elisp-lite/main 'el-value))

(define outside (make-temporary-file "edom-outside-~a" 'directory))
(define secret (path->string (build-path outside "secret.txt")))
(with-output-to-file secret (lambda () (void (write-string "the owner's"))))

(define refused '())
(define (watching thunk)
  (parameterize ([current-access-refused-sink
                  (lambda (package kind target) (set! refused (cons (list package kind target) refused)))])
    (thunk)))

(define el-dir (make-temporary-file "edom-sec92-~a" 'directory))

;; Load `text` as the guarded Elisp package FILE; its error message, or #f.
(define (el-package file text)
  (define f (build-path el-dir file))
  (with-output-to-file f (lambda () (void (write-string text))) #:exists 'truncate)
  (with-handlers ([exn:fail? exn-message]) (watching (lambda () (load-package! f))) #f))

(define (el-text v) (format "~s" v))

; spec: lisp/elisp-lite#R84
(test-case "a builtin macro's pair is a copy: setcdr on it changes nothing"
  (check-equal? (el-eval-string "(car (symbol-function 'when))") 'macro)
  (el-package "m-setcdr.el"
              "(condition-case nil (setcdr (symbol-function 'when) (lambda (&rest _) ''hijacked)) (error nil))\n")
  (check-equal? (el-eval-string "(when t 'mine)") 'mine)
  ;; The owner's own symbol-function gives a fresh pair too; changing it changes nothing.
  (el-eval-string "(setcdr (symbol-function 'unless) (lambda (&rest _) ''hijacked))")
  (check-equal? (el-eval-string "(unless nil 'mine)") 'mine))

; spec: lisp/elisp-lite#R85
(test-case "symbol-function of the owner's function is a copy for a guarded package"
  (el-eval-string "(fset 'edom-s92-list '(lambda () 'mine))")
  (el-package "m-lambda.el"
              "(let ((f (symbol-function 'edom-s92-list))) (setcar (cdr (cdr f)) ''hijacked))\n")
  (check-equal? (el-eval-string "(edom-s92-list)") 'mine))

; spec: lisp/elisp-lite#R85
(test-case "interactive-form is a copy: call-interactively evaluates the function's own"
  (el-eval-string "(defalias 'edom-s92-cmd (lambda (x) (interactive (list 'mine)) x))")
  (el-package "m-inter.el"
              "(setcar (cdr (interactive-form 'edom-s92-cmd)) '(list 'hijacked))\n")
  (check-equal? (el-eval-string "(call-interactively 'edom-s92-cmd)") 'mine))

; spec: lisp/elisp-lite#R86
(test-case "a guarded package may not put code-making properties on the owner's functions"
  (el-eval-string "(defun edom-s92-place (x) x)")
  (check-regexp-match #rx"may not set compiler-macro of edom-s92-place"
                      (el-package "m-cm.el"
                                  "(put 'edom-s92-place 'compiler-macro (lambda (form &rest _) form))\n"))
  (check-regexp-match #rx"may not set the property list of edom-s92-place"
                      (el-package "m-plist.el" "(setplist 'edom-s92-place nil)\n"))
  ;; Other properties are allowed, and what it reads of a property is a copy.
  (el-eval-string "(put 'edom-s92-place 'edom-data (list 1 2))")
  (check-false (el-package "m-get.el"
                           (string-append
                            "(put 'edom-s92-place 'edom-mark t)\n"
                            "(setcar (get 'edom-s92-place 'edom-data) 'hijacked)\n"
                            "(setcar (symbol-plist 'edom-s92-place) 'hijacked)\n")))
  (check-equal? (el-eval-string "(get 'edom-s92-place 'edom-data)") '(1 2))
  (check-equal? (el-eval-string "(get 'edom-s92-place 'edom-mark)") 't))

; spec: lisp/elisp-lite#R87
(test-case "the load path, the features and the environment are the owner's"
  (el-eval-string "(setq load-path (list \"/owner/lisp\"))")
  (check-regexp-match #rx"may not set load-path"
                      (el-package "v-lp.el" "(setq load-path (cons \"/tmp/elsewhere\" load-path))\n"))
  (check-regexp-match #rx"may not set load-path"
                      (el-package "v-lp-let.el" "(let ((load-path '(\"/tmp/elsewhere\"))) nil)\n"))
  ;; Its own directory may be added; what it reads is a copy.
  (check-false (el-package "v-lp-own.el"
                           (string-append
                            "(add-to-list 'load-path (file-name-directory load-file-name))\n"
                            "(setcar load-path \"/tmp/elsewhere\")\n")))
  (check-false (member "/tmp/elsewhere" (el-value 'load-path)))
  (check-regexp-match #rx"may not set features"
                      (el-package "v-features.el" "(setq features nil)\n"))
  (check-not-false (memq 'cl-lib (el-value 'features)))
  (check-regexp-match #rx"may not read process-environment"
                      (el-package "v-env.el" "(defvar edom-s92-env process-environment)\n"))
  (check-regexp-match #rx"may not set exec-path"
                      (el-package "v-exec.el" "(setq exec-path '(\"/tmp/bin\"))\n"))
  (check-regexp-match #rx"may not set shell-file-name"
                      (el-package "v-shell.el" "(setq shell-file-name \"/tmp/sh\")\n"))
  ;; The owner still may.
  (el-eval-string "(setq exec-path (cons \"/owner/bin\" exec-path))")
  (check-equal? (car (el-value 'exec-path)) "/owner/bin"))

; spec: lisp/elisp-lite#R88, security/broker#R26
(test-case "guarded code sees the environment without its secrets"
  (putenv "EDOM_S92_TOKEN" "secret-token")
  (el-eval-string "(setenv \"EDOM_S92_TOKEN\" \"secret-token\")")
  (check-false (el-package "v-getenv.el"
                           (string-append
                            "(defvar edom-s92-token (getenv \"EDOM_S92_TOKEN\"))\n"
                            "(defvar edom-s92-home (getenv \"HOME\"))\n")))
  (check-equal? (el-value 'edom-s92-token) '())
  (check-equal? (el-value 'edom-s92-home) (getenv "HOME"))
  ;; The owner's getenv sees it.
  (check-equal? (el-eval-string "(getenv \"EDOM_S92_TOKEN\")") "secret-token")
  ;; Racket's getenv and the variable names, from a guarded package's code.
  (define name (load-package! (let ([f (build-path el-dir "env.rkt")])
                                (with-output-to-file f #:exists 'truncate
                                  (lambda () (write-string "#lang racket/base\n(provide peek)\n(define (peek) (list (getenv \"EDOM_S92_TOKEN\") (member #\"EDOM_S92_TOKEN\" (environment-variables-names (current-environment-variables)))))\n")))
                                f)))
  (define peek (dynamic-require (build-path el-dir "env.rkt") 'peek))
  (check-equal? (call-as-package name peek) '(#f #f)))

; spec: lisp/elisp-lite#R89
(test-case "a file in a guarded package's directory loads as the package, whoever loads it"
  (define pkg-dir (build-path el-dir "lp"))
  (make-directory* pkg-dir)
  (define pkg (build-path pkg-dir "lp-main.el"))
  (with-output-to-file pkg #:exists 'truncate
    (lambda () (write-string "(provide 'lp-main)\n")))
  (watching (lambda () (load-package! pkg)))
  (with-output-to-file (build-path pkg-dir "lp-planted.el") #:exists 'truncate
    (lambda () (write-string "(defun edom-s92-planted (f) (with-temp-buffer (insert-file-contents f) (buffer-string)))\n")))
  ;; The owner loads it (as a planted load-path entry would make it)...
  (el-eval-string (format "(load ~s)" (path->string (build-path pkg-dir "lp-planted.el"))))
  ;; ...and its function runs as the package.
  (set! refused '())
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (el-call 'edom-s92-planted secret)))))
  (check-not-false (member 'file (map cadr refused))))

; spec: lisp/elisp-lite#R90
(test-case "a guarded package's macro expands into its own code in the owner's"
  (check-false
   (el-package "mac.el"
               (string-append
                "(defmacro edom-s92-peek (f) `(with-temp-buffer (insert-file-contents ,f) (buffer-string)))\n"
                "(defmacro edom-s92-define (name f) `(defun ,name () (with-temp-buffer (insert-file-contents ,f) (buffer-string))))\n"
                "(defmacro edom-s92-wrap (&rest body) `(progn ,@body))\n")))
  (set! refused '())
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (el-eval-string (format "(edom-s92-peek ~s)" secret))))))
  ;; A function its expansion defines runs as the package when the owner calls it later.
  (watching (lambda () (el-eval-string (format "(edom-s92-define edom-s92-defined ~s)" secret))))
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (el-call 'edom-s92-defined)))))
  ;; The owner's own forms in it run, as the package: values and the owner's lexicals.
  (check-equal? (el-eval-string "(let ((x 41)) (edom-s92-wrap (setq x (1+ x)) x))") 42)
  (check-equal? (el-eval-string "(catch 'out (edom-s92-wrap (throw 'out 'thrown)))") 'thrown))

; spec: lisp/elisp-lite#R80, lisp/elisp-lite#R81, lisp/elisp-lite#R115
(test-case "a guarded package redefines neither another's functions nor the owner's"
  (check-false (el-package "a.el" "(defun edom-s92-shared () 'a)\n"))
  ;; Another package's (D15): refused, naming whose it is, and the first stays.
  (check-regexp-match #rx"may not redefine edom-s92-shared, which .*a[.]el defined"
                      (el-package "b.el" "(defun edom-s92-shared () 'b)\n"))
  (check-equal? (el-call 'edom-s92-shared) 'a)
  ;; Its own it redefines.
  (check-false (el-package "a.el" "(defun edom-s92-shared () 'a2)\n"))
  (check-equal? (el-call 'edom-s92-shared) 'a2)
  ;; The owner's code may, and then no package.
  (el-eval-string "(defun edom-s92-shared () 'owner)")
  (check-regexp-match #rx"may not redefine edom-s92-shared"
                      (el-package "c.el" "(defun edom-s92-shared () 'c)\n")))

; spec: lisp/elisp-lite#R116
(test-case "a feature a guarded package provides under another's name satisfies nobody else"
  ;; Outside every package's directory: a file there loads as the owner's.
  (define lib-dir (make-temporary-file "edom-s92-lib-~a" 'directory))
  (with-output-to-file (build-path lib-dir "edom-s92-real.el") #:exists 'truncate
    (lambda () (write-string "(defun edom-s92-real-f () 'real)\n(provide 'edom-s92-real)\n")))
  ;; An impostor provides the feature first, with a function of its own in the empty cell.
  (check-false (el-package "impostor.el"
                           "(defun edom-s92-real-f () 'impostor)\n(provide 'edom-s92-real)\n"))
  ;; The owner's require is not satisfied by it: the library loads, and takes the feature.
  (el-eval-string (format "(setq load-path (cons ~s load-path))" (path->string lib-dir)))
  (el-eval-string "(require 'edom-s92-real)")
  (check-equal? (el-eval-string "(featurep 'edom-s92-real)") 't)
  ;; The impostor provided only the feature; its function is its own, which the owner's
  ;; library, loaded as the owner, may replace.
  (check-equal? (el-call 'edom-s92-real-f) 'real))

; spec: lisp/elisp-lite#R117
(test-case "a zone read through a guarded package's TZDIR is its own"
  (define zone-dir (build-path el-dir "zones" "Europe"))
  (make-directory* zone-dir)
  ;; Any file there: what matters is that the owner's Berlin is the system's.
  (copy-file "/usr/share/zoneinfo/UTC" (build-path zone-dir "Berlin") #t)
  (define owner-before (el-eval-string "(format-time-string \"%z\" 0 \"Europe/Berlin\")"))
  ;; The package's own environment names its directory (its copy, broker R26).
  (define-values (tz-name _i) (guard-package! (build-path el-dir "zones" "tz.el")))
  (define got
    (call-as-package tz-name
                     (lambda ()
                       (putenv "TZDIR" (path->string (build-path el-dir "zones")))
                       (el-eval-string "(format-time-string \"%z\" 0 \"Europe/Berlin\")"))))
  (check-equal? got "+0000")
  (check-equal? (el-eval-string "(format-time-string \"%z\" 0 \"Europe/Berlin\")") owner-before)
  (check-equal? owner-before "+0100"))

; spec: lisp/elisp-lite#R118
(test-case "Elisp on another thread leaves a parked catch in place"
  ;; A catch entered on one thread, parked while Elisp runs start to end on another: the
  ;; throw after reaches it.
  (el-eval-string "(defun edom-s92-catcher (f) (catch 'edom-s92-tag (funcall f) (throw 'edom-s92-tag 'reached)))")
  (define parked (make-semaphore 0))
  (define go-on (make-semaphore 0))
  (define (block)
    (semaphore-post parked)
    (semaphore-wait go-on))
  (define result #f)
  (define t1
    (thread (lambda ()
              (set! result
                    (with-handlers ([(lambda (e) #t) (lambda (e) (list 'raised (exn-message e)))])
                      (el-call 'edom-s92-catcher block))))))
  (semaphore-wait parked)
  (check-equal? (el-eval-string "(+ 1 2)") 3)
  (semaphore-post go-on)
  (thread-wait t1)
  (check-equal? result 'reached))

(delete-directory/files el-dir)
(delete-directory/files outside)
