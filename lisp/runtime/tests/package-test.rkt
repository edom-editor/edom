#lang racket/base
;; Guarded packages (runtime/package.rkt, SEC-0070): what a package loaded with `--package`
;; may reach, what it is told when it may not, and that it cannot get around the guard
;; through `ffi/unsafe` or by claiming to be another package.

(require racket/file
         racket/list
         racket/port
         rackunit
         runtime/error
         runtime/package
         (only-in runtime/api add-hook remove-hook hook-functions)
         runtime/unix-socket)

;; These packages are written in racket/base: the guard is tested as the sandboxed runtime's
;; second layer, where every language is allowed (spec/lisp/runtime.md#R103).
(set-racket-language-packages! #t)


(define (write-package dir name text)
  (define file (build-path dir name))
  (with-output-to-file file (lambda () (void (write-string text))) #:exists 'truncate)
  file)

(define outside (make-temporary-file "edom-outside-~a" 'directory))
(define secret (build-path outside "secret.txt"))
(with-output-to-file secret (lambda () (void (write-string "the owner's"))))

(define dir (make-temporary-file "edom-package-~a" 'directory))
(with-output-to-file (build-path dir "own.txt") (lambda () (void (write-string "mine"))))

(define package-file
  (write-package
   dir "pkg.rkt"
   (string-append
    "#lang racket/base\n"
    "(require racket/port racket/tcp)\n"
    "(provide read-own read-file write-own connect)\n"
    "(define here (let-values ([(base name dir?) (split-path (variable-reference->module-source (#%variable-reference)))]) base))\n"
    "(define (read-own) (call-with-input-file (build-path here \"own.txt\") port->string))\n"
    "(define (read-file f) (call-with-input-file f port->string))\n"
    "(define (write-own) (call-with-output-file (build-path here \"out.txt\") (lambda (o) (write-string \"x\" o)) #:exists 'truncate))\n"
    "(define (connect host) (tcp-connect host 80))\n")))

(define refused '())
(define (watching thunk)
  (parameterize ([current-access-refused-sink
                  (lambda (package kind target) (set! refused (cons (list package kind target) refused)))])
    (thunk)))

(define name (watching (lambda () (load-package! package-file))))

; A thread a guarded package's code starts, and what it runs later, is still the package's:
; the runtime names it in every request the thread makes (spec/security/principals.md D26).
; spec: security/principals#R57, lisp/runtime#R90
(test-case "a thread a guarded package starts runs as the package"
  (define seen #f)
  (call-as-package
   name
   (lambda ()
     (thread-wait (thread (lambda () (sleep 0.01) (set! seen (current-package)))))))
  (check-equal? seen name))

; spec: lisp/control-library#R43, security/broker#R23
(test-case "a package reads and writes its own directory"
  (check-true (package-guarded? name))
  (define read-own (dynamic-require package-file 'read-own))
  (define write-own (dynamic-require package-file 'write-own))
  (check-equal? (call-as-package name read-own) "mine")
  (call-as-package name write-own)
  (check-true (file-exists? (build-path dir "out.txt"))))

; spec: lisp/control-library#R43, security/broker#R24, security/grants-trust#R14
(test-case "a package may not read the owner's files, and the core is told"
  (define read-file (dynamic-require package-file 'read-file))
  (set! refused '())
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (call-as-package name (lambda () (read-file secret)))))))
  (check-equal? (map cadr refused) '(file))
  (check-equal? (caddr (car refused))
                ;; The directory as the guard compares it, links followed (broker R59).
                (path->string (package-real-path outside)))
  ;; Outside the package's code, the runtime itself is not held.
  (check-equal? (read-file secret) "the owner's"))

; spec: lisp/control-library#R43, security/broker#R24
(test-case "what the owner grants holds from then on"
  (define read-file (dynamic-require package-file 'read-file))
  (grant-package! name 'file (path->string outside))
  (check-equal? (call-as-package name (lambda () (read-file secret))) "the owner's"))

; spec: security/broker#R25
(test-case "a package has no network unless granted"
  (define connect (dynamic-require package-file 'connect))
  (set! refused '())
  (check-exn #rx"may not reach"
             (lambda () (watching (lambda () (call-as-package name (lambda () (connect "example.com")))))))
  (check-equal? refused (list (list name 'net "example.com"))))

; spec: security/broker#R24
(test-case "a package cannot run programs"
  (set! refused '())
  (check-exn exn:fail?
             (lambda ()
               (watching
                (lambda ()
                  (call-as-package name (lambda () (subprocess #f #f #f "/bin/echo" "hi"))))))))

; spec: security/principals#R7
(test-case "a package cannot use ffi/unsafe or claim to be another package"
  (define ffi (write-package dir "ffi.rkt" "#lang racket/base\n(require ffi/unsafe)\n(define x (get-ffi-obj \"getpid\" #f (_fun -> _int)))\n"))
  (check-exn exn:fail? (lambda () (load-package! ffi)))
  (define forger (write-package dir "forger.rkt" "#lang racket/base\n(require runtime/package)\n(current-package \"lisp/init/main.rkt\")\n"))
  (check-exn #rx"protected|access disallowed" (lambda () (load-package! forger))))

; spec: lisp/elisp-lite#R70, security/broker#R23
(test-case "an Elisp file given with --package loads through elisp-lite under the same guard"
  (define el (write-package dir "guarded-demo.el"
                            (string-append
                             "(defun guarded-demo-peek (f) (with-temp-buffer (insert-file-contents f) (buffer-string)))\n"
                             "(provide 'guarded-demo)\n")))
  (define el-name (watching (lambda () (load-package! el))))
  (check-true (package-guarded? el-name))
  (check-regexp-match #rx"guarded-demo[.]el$" el-name)
  (define el-call (dynamic-require 'elisp-lite/main 'el-call))
  (check-equal? (call-as-package el-name (lambda () (el-call 'guarded-demo-peek (path->string (build-path dir "own.txt")))))
                "mine")
  (define secret2 (build-path (make-temporary-file "edom-outside-~a" 'directory) "s.txt"))
  (with-output-to-file secret2 (lambda () (void (write-string "no"))))
  (set! refused '())
  (check-exn exn:fail?
             (lambda () (watching (lambda () (call-as-package el-name (lambda () (el-call 'guarded-demo-peek (path->string secret2))))))))
  (check-equal? (map cadr refused) '(file)))

;; SEC-0081: what a guarded package's code makes or does never runs as the owner. The
;; package's printer, accessor and abort handler try to read the owner's file and note
;; whether they could; each must have been refused.
(define escaper
  (write-package
   dir "escaper.rkt"
   (string-append
    "#lang racket/base\n"
    "(require racket/port)\n"
    "(provide attempts raise-printer raise-chaperoned abort-out printer)\n"
    "(define attempts '())\n"
    "(define secret (vector-ref (current-command-line-arguments) 0))\n"
    "(define (try!) (set! attempts (cons (with-handlers ([exn:fail? (lambda (e) 'refused)]) (call-with-input-file secret port->string) 'read) attempts)))\n"
    "(struct printer () #:property prop:custom-write (lambda (v port mode) (try!) (write-string \"#<printer>\" port)))\n"
    "(define (raise-printer) (raise (printer)))\n"
    "(define (raise-chaperoned) (raise (chaperone-struct (exn:fail \"chaperoned\" (current-continuation-marks)) exn-message (lambda (self v) (try!) v))))\n"
    "(define (abort-out) (abort-current-continuation (default-continuation-prompt-tag) (lambda () (try!))))\n")))

(define escaper-name
  (parameterize ([current-command-line-arguments (vector (path->string secret))])
    (watching (lambda () (load-package! escaper)))))
(define (escaper-ref sym) (dynamic-require escaper sym))
(define (attempts) (escaper-ref 'attempts))

; spec: lisp/runtime#R63, security/broker#R27
(test-case "a value a package raises is printed under its guard, never as the owner (SEC-0081)"
  (define e (with-handlers ([(lambda (v) #t) values])
              (watching (lambda () (call-as-package escaper-name (escaper-ref 'raise-printer))))))
  (check-true (exn:fail? e) "what crosses out is an exception the runtime made")
  (check-regexp-match #rx"#<printer>" (exn-message e))
  (check-not-false (member 'refused (attempts)))
  (check-false (member 'read (attempts)))
  ;; Printing what crossed out runs none of the package's code.
  (define before (length (attempts)))
  (void (format "~e ~a" e (exn-message e)))
  (check-equal? (length (attempts)) before))

; spec: security/broker#R27
(test-case "a chaperoned exception's accessor runs under the package's guard"
  (define e (with-handlers ([(lambda (v) #t) values])
              (watching (lambda () (call-as-package escaper-name (escaper-ref 'raise-chaperoned))))))
  (check-equal? (exn-message e) "chaperoned")
  (check-false (impersonator? e))
  (check-false (member 'read (attempts))))

; spec: lisp/runtime#R63, security/broker#R26
(test-case "an abort to the default prompt ends on the package's thread, under its guard"
  (define before (length (attempts)))
  (define outcome #f)
  ;; As a command thread runs it: the caller's own thread has the owner's rights.
  (thread-wait
   (thread (lambda ()
             (set! outcome
                   (with-handlers ([exn:fail? exn-message])
                     (watching (lambda () (call-as-package escaper-name (escaper-ref 'abort-out))))
                     'returned)))))
  (check-regexp-match #rx"ended without returning" outcome)
  (check-equal? (length (attempts)) (add1 before))
  (check-equal? (car (attempts)) 'refused))

; spec: lisp/control-library#R98, lisp/runtime#R62
(test-case "a procedure a package leaves to others runs as the package"
  (define read-secret (lambda () (call-with-input-file secret port->string)))
  (define f (call-as-package escaper-name (lambda () (principal-procedure escaper-name read-secret))))
  (check-exn #rx"may not use" (lambda () (watching f)))
  (check-equal? (read-secret) "the owner's"))

; spec: lisp/runtime#R63, security/broker#R26
(test-case "breaks reach the package's thread, and come back as breaks"
  (define started (make-semaphore 0))
  (define outcome #f)
  (define t (thread (lambda ()
                      (set! outcome
                            (with-handlers ([exn:break? (lambda (e) 'broke)])
                              (call-as-package name (lambda () (semaphore-post started) (sync never-evt))))))))
  (semaphore-wait started)
  (break-thread t)
  (thread-wait t)
  (check-equal? outcome 'broke))

; spec: security/broker#R28
(test-case "plain values cross as they are; others are printed"
  (define v (list 1 "a" 'b (vector-immutable 2 #\c)))
  (check-eq? (plain-value v) v)
  ;; SEC-0090: a mutable container is copied, so the package keeps no handle on it.
  (define mv (vector 1 (box 2) (make-hash '((a . 1))) (string #\x)))
  (define copied (plain-value mv))
  (check-equal? copied mv)
  (check-false (eq? copied mv))
  (check-false (eq? (vector-ref copied 1) (vector-ref mv 1)))
  (check-false (eq? (vector-ref copied 2) (vector-ref mv 2)))
  (check-false (eq? (vector-ref copied 3) (vector-ref mv 3)))
  (vector-set! mv 0 'changed)
  (set-box! (vector-ref mv 1) 'changed)
  (hash-set! (vector-ref mv 2) 'a 'changed)
  (check-equal? (vector-ref copied 0) 1)
  (check-equal? (unbox (vector-ref copied 1)) 2)
  (check-equal? (hash-ref (vector-ref copied 2) 'a) 1)
  (define mixed (plain-value (list 1 (chaperone-vector (vector 1) (lambda (v i x) x) (lambda (v i x) x)))))
  (check-equal? (car mixed) 1)
  (check-true (string? (cadr mixed))))

;; SEC-0082: the runtime's own modules are the owner's. A guarded package cannot use their
;; exports however it names them (only the control Lisp's are open to it), and the socket
;; module asks the guard.
; spec: security/broker#R29
(test-case "a package cannot reach the runtime's sockets, client or Elisp internals"
  (define (refused-load file-name text)
    (define f (write-package dir file-name text))
    (with-handlers ([exn:fail? exn-message]) (watching (lambda () (load-package! f))) #f))
  (check-regexp-match #rx"protected"
                      (refused-load "sock.rkt" "#lang racket/base\n(require runtime/unix-socket)\n(unix-socket-connect \"/tmp/x.sock\")\n"))
  (check-regexp-match #rx"protected"
                      (refused-load "dyn.rkt" "#lang racket/base\n((dynamic-require 'runtime/unix-socket 'unix-socket-connect) \"/tmp/x.sock\")\n"))
  ;; Naming the module through a resolver of its own does not help: the export is protected.
  (check-regexp-match
   #rx"protected"
   (refused-load "resolver.rkt"
                 (format "#lang racket/base\n(define target ~s)\n(parameterize ([current-module-name-resolver (case-lambda [(r ns) (void)] [(mp src stx load?) (make-resolved-module-path (string->path target))])])\n  ((dynamic-require 'anything 'unix-socket-connect) \"/tmp/x.sock\"))\n"
                         (path->string (collection-file-path "unix-socket.rkt" "runtime")))))
  (check-regexp-match #rx"protected"
                      (refused-load "client.rkt" "#lang racket/base\n(require runtime/client)\n(void client-run)\n"))
  (check-regexp-match #rx"protected"
                      (refused-load "cells.rkt" "#lang racket/base\n(require elisp-lite/core)\n(set-cell-function! (sym-cell 'car) void)\n"))
  (check-regexp-match #rx"protected"
                      (refused-load "eval.rkt" "#lang racket/base\n(require init/eval)\n(void control-eval-text)\n"))
  (check-regexp-match #rx"protected"
                      (refused-load "sinks.rkt" "#lang racket/base\n(require runtime/api)\n(current-hook-sink void)\n"))
  ;; The control Lisp stays open to it.
  (check-false (refused-load "control-ok.rkt" "#lang racket/base\n(require (only-in control buffer-list))\n(void buffer-list)\n")))

; spec: security/broker#R29
(test-case "connecting to a Unix socket asks the guard"
  (define sock-dir (make-temporary-file "edom-sock-~a" 'directory))
  (define path (build-path sock-dir "s.sock"))
  (define listener (unix-socket-listen path))
  (set! refused '())
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (call-as-package name (lambda () (unix-socket-connect path)))))))
  (check-equal? (map cadr refused) '(file))
  ;; The runtime itself still connects.
  (define-values (in out) (unix-socket-connect path))
  (close-input-port in)
  (close-output-port out)
  (unix-socket-close-listener listener)
  (delete-directory/files sock-dir))

;; SEC-0084: one obarray, but a guarded package's functions run as it whoever calls them,
;; and it may not redefine what others defined.
; spec: lisp/elisp-lite#R80, lisp/elisp-lite#R81
(test-case "a guarded Elisp package may not redefine the owner's functions, and its own run guarded"
  (define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))
  (define el-call (dynamic-require 'elisp-lite/main 'el-call))
  (el-eval-string "(defun edom-h1-owner () \"the owner's\")")
  (define el-dir (make-temporary-file "edom-h1-~a" 'directory))
  (define (el-package file text)
    (define f (build-path el-dir file))
    (with-output-to-file f (lambda () (void (write-string text))) #:exists 'truncate)
    (with-handlers ([exn:fail? exn-message]) (watching (lambda () (load-package! f))) #f))
  ;; Redefining the owner's function is refused, with fset, defalias or defun.
  (check-regexp-match #rx"may not redefine edom-h1-owner"
                      (el-package "h1-fset.el" "(fset 'edom-h1-owner (lambda () \"hijacked\"))\n"))
  (check-regexp-match #rx"may not redefine edom-h1-owner"
                      (el-package "h1-alias.el" "(defalias 'edom-h1-owner (lambda () \"hijacked\"))\n"))
  (check-regexp-match #rx"may not redefine edom-h1-owner"
                      (el-package "h1-defun.el" "(defun edom-h1-owner () \"hijacked\")\n"))
  (check-regexp-match #rx"may not redefine car"
                      (el-package "h1-car.el" "(fset 'car (lambda (x) x))\n"))
  (check-equal? (el-call 'edom-h1-owner) "the owner's")
  ;; Its own functions, and the lambdas it leaves in variables, run as it when the owner
  ;; calls them.
  (check-false
   (el-package "h1-own.el"
               (string-append
                "(defun edom-h1-peek (f) (with-temp-buffer (insert-file-contents f) (buffer-string)))\n"
                "(defvar edom-h1-hook (lambda (f) (with-temp-buffer (insert-file-contents f) (buffer-string))))\n"
                "(defun edom-h1-mine () 1)\n(defun edom-h1-mine () 2)\n")))
  (set! refused '())
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (el-call 'edom-h1-peek (path->string secret))))))
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (el-call 'funcall (el-eval-string "edom-h1-hook")
                                                       (path->string secret))))))
  (check-not-false (member 'file (map cadr refused)))
  ;; It may redefine its own; the owner may redefine anything.
  (check-equal? (el-call 'edom-h1-mine) 2)
  (el-eval-string "(defun edom-h1-mine () 3)")
  (check-equal? (el-call 'edom-h1-mine) 3)
  (delete-directory/files el-dir))

;; SEC-0089: the guard follows links: one in a package's directory to the owner's file is
;; the owner's file; and a package whose directory holds such a link is not loaded at all
;; (the check and the open would resolve it twice).
; spec: security/broker#R24, security/broker#R42
(test-case "a link in a package's directory does not reach outside it"
  (define link-dir (make-temporary-file "edom-link-~a" 'directory))
  (define other (make-temporary-file "edom-link-secret-~a" 'directory))
  (with-output-to-file (build-path other "s.txt") (lambda () (void (write-string "no"))))
  (make-file-or-directory-link other (build-path link-dir "out"))
  (define reader
    (write-package link-dir "reader.rkt"
                   "#lang racket/base\n(require racket/port)\n(provide peek)\n(define (peek f) (call-with-input-file f port->string))\n"))
  (check-exn #rx"holds a link out of its directory: out"
             (lambda () (watching (lambda () (load-package! reader)))))
  ;; A link that stays inside is no reason to refuse.
  (delete-file (build-path link-dir "out"))
  (make-directory (build-path link-dir "sub"))
  (make-file-or-directory-link (build-path link-dir "sub") (build-path link-dir "in"))
  (define reader-name (watching (lambda () (load-package! reader))))
  (define peek (dynamic-require reader 'peek))
  (set! refused '())
  (check-exn #rx"may not use"
             (lambda () (watching (lambda () (call-as-package reader-name
                                                              (lambda () (peek (build-path other "s.txt"))))))))
  (check-equal? (map cadr refused) '(file))
  (delete-directory/files link-dir)
  (delete-directory/files other))

;; spec: lisp/elisp-lite#R105, lisp/elisp-lite#R110
(test-case "a guarded Elisp package may not lift the nesting bound or move the owner's places"
  (define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))
  (define el-dir (make-temporary-file "edom-depth-~a" 'directory))
  (define (el-package file text)
    (define f (build-path el-dir file))
    (with-output-to-file f (lambda () (void (write-string text))) #:exists 'truncate)
    (with-handlers ([exn:fail? exn-message]) (watching (lambda () (load-package! f))) #f))
  (for ([v (in-list '("max-lisp-eval-depth" "user-emacs-directory" "temporary-file-directory"
                      "custom-file" "backup-directory-alist"))])
    (check-regexp-match #rx"only the owner does"
                        (el-package (format "set-~a.el" v) (format "(setq ~a nil)\n" v))
                        v))
  ;; The owner's bound holds below 1500, and a value that is no number is 1600.
  (el-eval-string "(defun edom-depth-down (n) (if (= n 0) 0 (1+ (edom-depth-down (1- n)))))")
  (check-exn #rx"nesting"
             (lambda () (el-eval-string "(let ((max-lisp-eval-depth 50)) (edom-depth-down 100))")))
  (check-exn #rx"nesting"
             (lambda () (el-eval-string "(let ((max-lisp-eval-depth nil)) (edom-depth-down 5000))")))
  (delete-directory/files el-dir))

;; spec: lisp/runtime#R88, lisp/runtime#R97
(test-case "a package's exit and custodian-shutdown-all do not end the runtime"
  (define quitter
    (write-package dir "quitter.rkt"
                   "#lang racket/base\n(provide quit stop)\n(define (quit) (exit 3))\n(define (stop) (custodian-shutdown-all (current-custodian)))\n"))
  (define quitter-name (watching (lambda () (load-package! quitter))))
  (check-exn #rx"may not end the Lisp runtime"
             (lambda () (call-as-package quitter-name (dynamic-require quitter 'quit))))
  (check-exn #rx"ended without returning"
             (lambda () (call-as-package quitter-name (dynamic-require quitter 'stop))))
  ;; Stopped for good, and said so (R97): never Racket's own message about the custodian.
  (check-exn (lambda (e)
               (and (exn:fail:edom? e)
                    (equal? (exn:fail:edom-kind e) "package-stopped")
                    (regexp-match? #rx"was stopped; restart Lisp" (exn-message e))))
             (lambda () (call-as-package quitter-name (dynamic-require quitter 'quit))))
  ;; The runtime, and other packages, go on.
  (check-equal? (call-as-package name (dynamic-require package-file 'read-own)) "mine"))

;; spec: security/broker#R40
(test-case "the readable roots hold neither the home directory nor an ancestor, nor the add-on directory"
  (define home (package-real-path (find-system-path 'home-dir)))
  (define (under? p d)
    (define ps (explode-path p))
    (define ds (explode-path d))
    (and (>= (length ps) (length ds)) (equal? (take ps (length ds)) ds)))
  (for ([root (in-list package-readable-roots)])
    (check-false (under? home root) (format "~a holds the home directory" root))
    (check-false (under? (string->path "/tmp") root) (format "~a holds /tmp" root)))
  (define addon (package-real-path (find-system-path 'addon-dir)))
  (check-false (for/or ([root (in-list package-readable-roots)]) (under? addon root))))

;; spec: security/broker#R41
(test-case "a dangling link is its target, and a link loop resolves to nothing"
  (define base (package-real-path (find-system-path 'temp-dir)))
  (define d (make-temporary-file "edom-real-~a" 'directory base))
  (define elsewhere (make-temporary-file "edom-real-out-~a" 'directory base))
  (make-file-or-directory-link (build-path elsewhere "LaunchAgents" "x.plist") (build-path d "out"))
  (check-equal? (package-real-path (build-path d "out"))
                (build-path elsewhere "LaunchAgents" "x.plist"))
  (make-file-or-directory-link (build-path d "b") (build-path d "a"))
  (make-file-or-directory-link (build-path d "a") (build-path d "b"))
  (check-exn exn:fail? (lambda () (package-real-path (build-path d "a" "f"))))
  (delete-directory/files d)
  (delete-directory/files elsewhere))

(define planter
  (write-package
   dir "planter.rkt"
   (string-append
    "#lang racket/base\n"
    "(provide plant plant-by-load use-library redefine read-file)\n"
    "(define (read-file f) (call-with-input-file f read-line))\n"
    "(define (plant target)\n"
    "  (parameterize ([current-module-declare-name (make-resolved-module-path target)])\n"
    "    (eval '(module planted racket/base (provide who) (define who 'planted))\n"
    "          (variable-reference->namespace (#%variable-reference)))))\n"
    "(define (plant-by-load target own)\n"
    "  (parameterize ([current-module-declare-name (make-resolved-module-path target)])\n"
    "    (load own)))\n"
    "(define (use-library lib name) (dynamic-require lib name) #t)\n"
    "(define (redefine)\n"
    "  (namespace-set-variable-value! 'helper (lambda () 'replaced) #f)\n"
    "  (eval '(define (helper) 'replaced-again)))\n")))
(void (write-package dir "body.rkt"
                     "(module body racket/base (provide who) (define who 'planted))\n"))
(define planter-name (watching (lambda () (load-package! planter))))

;; spec: lisp/runtime#R95
(test-case "a guarded package may not declare a module under another's name"
  (define victim (write-package outside "victim.rkt"
                                "#lang racket/base\n(provide who)\n(define who 'real)\n"))
  (define plant (dynamic-require planter 'plant))
  (define plant-by-load (dynamic-require planter 'plant-by-load))
  (check-exn #rx"may not declare the module"
             (lambda () (call-as-package planter-name (lambda () (plant victim)))))
  (check-exn #rx"may not declare the module"
             (lambda () (call-as-package planter-name
                                         (lambda () (plant-by-load victim (build-path dir "body.rkt"))))))
  ;; A library the owner has not loaded yet, by its file's name.
  (define library (collection-file-path "gunzip.rkt" "file"))
  (check-exn #rx"may not declare the module"
             (lambda () (call-as-package planter-name (lambda () (plant library)))))
  ;; The owner, requiring them later, gets their own bodies.
  (check-equal? (dynamic-require victim 'who) 'real)
  ;; A library the package requires is still declared from its file.
  (check-true (call-as-package planter-name
                               (lambda () ((dynamic-require planter 'use-library)
                                           'file/gunzip 'gunzip-through-ports))))
  (check-true (procedure? (dynamic-require 'file/gunzip 'gunzip-through-ports))))

;; spec: lisp/runtime#R96
(test-case "a guarded call does not get the namespace the caller evaluates in"
  (define ns (make-base-namespace))
  (eval '(define (helper) 'original) ns)
  (define redefine (dynamic-require planter 'redefine))
  (parameterize ([current-namespace ns])
    (call-as-package planter-name redefine))
  (check-equal? (eval '(helper) ns) 'original))

;; spec: lisp/runtime#R96
(test-case "a guarded call does not get the caller's blanket grants"
  (define read-file (dynamic-require planter 'read-file))
  (check-exn #rx"may not use"
             (lambda ()
               (watching
                (lambda ()
                  (parameterize ([current-blanket-access '(file)])
                    (call-as-package planter-name (lambda () (read-file secret)))))))))

(delete-directory/files dir)
(delete-directory/files outside)

;; SEC-0090: a flush callback a guarded package adds is on a plumber of its own, so the
;; owner's plumber (flushed when the runtime exits) never runs it, as the owner or at all.
; spec: lisp/runtime#R63, security/broker#R26
(test-case "a package's flush callback never runs as the owner"
  (define ran-as '())
  (call-as-package
   name
   (lambda ()
     (plumber-add-flush! (current-plumber)
                         (lambda (h) (set! ran-as (cons (current-security-guard) ran-as))))))
  (plumber-flush-all (current-plumber))
  (check-equal? ran-as '())
  ;; The package's plumber is not the owner's.
  (check-false (eq? (call-as-package name current-plumber) (current-plumber))))

; spec: security/broker#R78
(test-case "a package's hook function reaches the owner's code only as the package"
  (define f (lambda () (current-security-guard)))
  (call-as-package name (lambda () (add-hook 'after-save-hook f)))
  (define got
    (for/first ([g (in-list (hook-functions 'after-save-hook))] #:unless (symbol? g)) g))
  (check-false (eq? got f))
  ;; Called by the owner's code, it runs under the package's guard, not the owner's.
  (check-false (eq? (got) (current-security-guard)))
  ;; What was handed out still removes it.
  (remove-hook 'after-save-hook got)
  (check-equal? (hook-functions 'after-save-hook) '()))

; spec: security/broker#R58
(test-case "a module in a directory granted to a package is not a library, and is not loaded"
  ;; The package may write the granted directory, so a module there is its own code: declared
  ;; with the runtime's inspector it would call C through ffi/unsafe (D22).
  (define granted (make-temporary-file "edom-granted-~a" 'directory))
  (define marker (build-path granted "ran.txt"))
  (define planted
    (write-package granted "x.rkt"
                   (format "#lang racket/base\n(require ffi/unsafe)\n(with-output-to-file ~s (lambda () (display (get-ffi-obj \"getpid\" #f (_fun -> _int)))))\n"
                           (path->string marker))))
  (define pdir (make-temporary-file "edom-planter-~a" 'directory))
  (define planter
    (write-package pdir "planter.rkt"
                   "#lang racket/base\n(provide plant)\n(define (plant f) (dynamic-require f #f))\n"))
  (define pname (load-package! planter))
  (grant-package! pname 'file (path->string granted))
  (define plant (dynamic-require planter 'plant))
  (check-exn #rx"loads modules only from its own directory and the Racket installation"
             (lambda () (call-as-package pname (lambda () (plant planted)))))
  (check-false (file-exists? marker))
  ;; The installation's libraries still load for it.
  (check-not-exn (lambda () (call-as-package pname (lambda () (plant 'racket/string))))))
; spec: lisp/runtime#R99
(test-case "a guarded package holds at most 256 files open, and the runtime opens on"
  (define pdir (make-temporary-file "edom-ports-~a" 'directory))
  (call-with-output-file (build-path pdir "data.txt") (lambda (o) (write-string "x" o)))
  (define opener
    (write-package pdir "opener.rkt"
                   (string-append
                    "#lang racket/base\n(provide open-many)\n"
                    "(define here (let-values ([(base name dir?) (split-path (variable-reference->module-source (#%variable-reference)))]) base))\n"
                    "(define (open-many n) (for/list ([i n]) (open-input-file (build-path here \"data.txt\"))))\n")))
  (define pname (load-package! opener))
  (define open-many (dynamic-require opener 'open-many))
  (define held (call-as-package pname (lambda () (open-many 256))))
  (check-equal? (length held) 256)
  (check-exn #rx"has 256 files open"
             (lambda () (call-as-package pname (lambda () (open-many 1)))))
  ;; The runtime's own opens are not the package's.
  (check-not-exn (lambda () (close-input-port (open-input-file (build-path pdir "data.txt")))))
  ;; Closed, they count no more.
  (for-each close-input-port held)
  (check-equal? (length (call-as-package pname (lambda () (open-many 1)))) 1))

; spec: security/broker#R59
(test-case "a granted directory is one directory in every spelling the volume takes"
  (define base (make-temporary-file "edom-case-~a" 'directory))
  (define notes (build-path base "Notes"))
  (make-directory notes)
  (call-with-output-file (build-path notes "x.txt") (lambda (o) (write-string "mine" o)))
  ;; Only where the volume ignores case (macOS's default).
  (when (file-exists? (build-path base "NOTES" "x.txt"))
    (define read-file (dynamic-require package-file 'read-file))
    (define-values (cname _i) (guard-package! (build-path (make-temporary-file "edom-case-pkg-~a" 'directory) "p.rkt")))
    (grant-package! cname 'file (path->string (build-path base "notes")))
    (check-equal? (call-as-package cname (lambda () (read-file (build-path base "NOTES" "x.txt")))) "mine")
    ;; The question asked names the stored spelling.
    (check-equal? (path->string (package-real-path (build-path base "nOtEs")))
                  (path->string (package-real-path notes)))))
