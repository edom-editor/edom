#lang racket/base
;; Elisp libraries loaded as packages (elisp-lite/package.rkt, docs/design/decisions/elisp-lite.md C-15 to
;; C-18): commands with inferred effect classes, refusal with the list of what is missing,
;; the guard, and the tier 1 target libraries when they have been fetched.

(module+ test
  (require rackunit
           racket/file
           racket/list
           "util.rkt"
           "../main.rkt"
           "../package.rkt"
           "../suite.rkt"
           "../../runtime/api.rkt"
           (only-in "../../runtime/package.rkt" current-access-refused-sink package-guarded?
                    call-as-package command-package))

  (define (write-lib dir name text)
    (define file (build-path dir name))
    (with-output-to-file file (lambda () (void (write-string text))) #:exists 'truncate)
    file)

  (define (run name text point)
    (define b (make-string-buffer text point))
    (parameterize ([current-buffer-backend b])
      ((command-proc (lookup-command name)))
      (list (string-buffer-contents b) (buffer-point))))

  (define dir (make-temporary-file "elisp-pkg-~a" 'directory))

  (define demo
    (write-lib dir "edom-demo.el" #<<EOF
;;; edom-demo.el --- a small library for the package loader's tests  -*- lexical-binding: t -*-
(defgroup edom-demo nil "Demo." :group 'tools)
(defcustom edom-demo-marker "*" "What `edom-demo-mark-line' inserts."
  :type 'string :group 'edom-demo)

(defun edom-demo--line-bounds ()
  (cons (line-beginning-position) (line-end-position)))

(defun edom-demo-mark-line ()
  "Put `edom-demo-marker' at the start of the line."
  (interactive)
  (save-excursion
    (goto-char (car (edom-demo--line-bounds)))
    (insert edom-demo-marker)))

(defun edom-demo-top ()
  "Go to the start of the buffer."
  (interactive)
  (goto-char (point-min)))

(defun edom-demo-save (file)
  "Write the buffer to FILE."
  (interactive (list "out.txt"))
  (write-region nil nil file))

(defun edom-demo-declared ()
  (declare (edom-effect pure))
  (interactive)
  (message "hi"))

(global-set-key (kbd "C-c m") 'edom-demo-mark-line)
(provide 'edom-demo)
EOF
               ))

  (define refused '())
  (define pkg
    (parameterize ([current-access-refused-sink
                    (lambda (p k t) (set! refused (cons (list p k t) refused)))])
      (elisp-package-load demo)))

  ; spec: lisp/elisp-lite#R76, lisp/elisp-lite#R78
  (test-case "a library's interactive functions become commands with inferred effect classes"
    (check-true (package-guarded? (elisp-package-name pkg)))
    (check-equal? (elisp-package-features pkg) '(edom-demo))
    (define effects (for/hash ([c (in-list (elisp-package-commands pkg))]) (values (car c) (cadr c))))
    (check-equal? (hash-ref effects "edom-demo-mark-line") 'reversible)
    (check-equal? (hash-ref effects "edom-demo-top") 'local)
    (check-equal? (hash-ref effects "edom-demo-save") 'external)
    (check-equal? (hash-ref effects "edom-demo-declared") 'pure)
    (check-equal? (caddr (assoc "edom-demo-mark-line" (elisp-package-commands pkg))) 'insert)
    (define c (lookup-command "edom-demo-mark-line"))
    (check-equal? (command-effect c) 'reversible)
    (check-regexp-match #rx"edom-demo[.]el$" (command-source-file c))
    (check-equal? (command-source-line c) 9)
    (check-not-false (member '("global" "C-c m" "edom-demo-mark-line") (recorded-bindings)))
    (check-equal? (elisp-package-options pkg) '((edom-demo-marker string edom-demo))))

  ; spec: lisp/elisp-lite#R77
  (test-case "a library declares itself a package, with its header, before its commands"
    (define m (findf (lambda (p) (equal? (package-manifest-name p) "edom-demo"))
                     (registered-packages)))
    (check-not-false m)
    (check-equal? (package-manifest-kind m) 'elisp)
    (check-equal? (package-manifest-description m) "a small library for the package loader's tests")
    (check-equal? (package-manifest-version m) "0")
    (check-equal? (package-manifest-depends m) '())
    (check-equal? (package-manifest-source m) (elisp-package-name pkg)))

  ; spec: lisp/elisp-lite#R77
  (test-case "a library's version and the packages it requires come from its header"
    (define sub (make-temporary-file "elisp-dep-~a" 'directory))
    (define dep (write-lib sub "edom-needs.el" #<<EOF
;;; edom-needs.el --- needs edom-demo
;; Version: 2.1.0
;; Package-Requires: ((emacs "25.1") (edom-demo "1.0") (cl-lib "0.5"))
(defun edom-needs-go () (interactive) (goto-char (point-min)))
(provide 'edom-needs)
EOF
                           ))
    (elisp-package-load dep)
    (define m (findf (lambda (p) (equal? (package-manifest-name p) "edom-needs"))
                     (registered-packages)))
    (check-equal? (package-manifest-version m) "2.1.0")
    (check-equal? (package-manifest-description m) "needs edom-demo")
    ;; emacs and cl-lib are not packages; edom-demo is.
    (check-equal? (package-manifest-depends m) '("edom-demo")))

  ; spec: lisp/elisp-lite#R50, lisp/elisp-lite#R78
  (test-case "a command edits through the buffer API, and an option changes what it does"
    (check-equal? (run "edom-demo-mark-line" "one\ntwo" 6) '("one\n*two" 7))
    (el-call 'customize-set-variable 'edom-demo-marker "- ")
    ;; save-excursion's point stays before text inserted at it.
    (check-equal? (run "edom-demo-mark-line" "x" 0) '("- x" 0))
    (check-equal? (run "edom-demo-top" "abc" 2) '("abc" 0)))

  ; spec: lisp/elisp-lite#R70
  (test-case "the guard holds a package's commands to its own directory"
    (define outside (make-temporary-file "elisp-outside-~a" 'directory))
    (define b (make-string-buffer "text" 0))
    ;; As the runtime runs a command: as the package that defined it.
    (define (save file)
      (call-as-package (command-package "edom-demo-save")
                       (lambda () ((command-proc (lookup-command "edom-demo-save")) file))))
    (set! refused '())
    (parameterize ([current-buffer-backend b]
                   [current-access-refused-sink
                    (lambda (p k t) (set! refused (cons (list p k t) refused)))])
      ;; Inside its directory: allowed.
      (save (path->string (build-path dir "out.txt")))
      (check-equal? (file->string (build-path dir "out.txt")) "text")
      ;; Outside: refused, and the core is told.
      (check-exn exn:fail?
                 (lambda () (save (path->string (build-path outside "stolen.txt"))))))
    (check-false (file-exists? (build-path outside "stolen.txt")))
    (check-equal? (map cadr refused) '(file)))

  ; spec: lisp/elisp-lite#R76
  (test-case "#:effects overrides an inferred class"
    (define d (make-temporary-file "elisp-pkg-~a" 'directory))
    (define f (write-lib d "edom-over.el"
                         "(defun edom-over-cmd () (interactive) (insert \"x\"))\n(provide 'edom-over)\n"))
    (define p (elisp-package-load f #:effects '((edom-over-cmd . external))))
    (check-equal? (command-effect (lookup-command "edom-over-cmd")) 'external)
    (check-equal? (caddr (car (elisp-package-commands p))) 'given))

  ; spec: lisp/elisp-lite#R73, lisp/elisp-lite#R74, lisp/elisp-lite#R75
  (test-case "a library that needs what tier 1 lacks is refused with the list, and taken back"
    (define d (make-temporary-file "elisp-pkg-~a" 'directory))
    (define f (write-lib d "edom-bad.el" #<<EOF
(defun edom-bad-highlight ()
  (interactive)
  (overlay-put (make-overlay (point) (1+ (point))) 'face 'bold))
(defun edom-bad-ask (name)
  (interactive "sName: ")
  (insert name))
(defun edom-bad-optional ()
  (if (fboundp 'some-optional-thing) (some-optional-thing) 1))
(provide 'edom-bad)
EOF
                         ))
    ;; Strict: the whole package is refused with the list, and taken back.
    (define e (with-handlers ([exn:fail:elisp-package? values]) (elisp-package-load f #:strict? #t) #f))
    (check-true (exn:fail:elisp-package? e))
    (check-equal? (sort (map car (exn:fail:elisp-package-missing e)) symbol<?)
                  '(|(interactive "s")| make-overlay overlay-put))
    (check-regexp-match #rx"make-overlay [(]called by edom-bad-highlight[)]" (exn-message e))
    (check-equal? (el-call 'featurep 'edom-bad) '())
    (check-false (procedure? (el-function 'edom-bad-optional)))
    ;; The commands that would fail are refused, with what they lack; the rest loads.
    (define p (elisp-package-load f))
    (check-equal? (elisp-package-refused p)
                  '(("edom-bad-highlight" make-overlay overlay-put)
                    ("edom-bad-ask" |(interactive "s")|)))
    (check-false (lookup-command "edom-bad-highlight"))
    (check-false (lookup-command "edom-bad-ask"))
    (check-equal? (map car (elisp-package-missing p)) '(make-overlay overlay-put))
    (check-equal? (cdr (assq 'make-overlay (elisp-package-missing p))) '(edom-bad-highlight))
    (check-equal? (el-call 'edom-bad-optional) 1)
    ;; Allowed explicitly, everything loads; the missing function signals when called.
    (define p2 (elisp-package-load f #:allow '(make-overlay overlay-put |(interactive "s")|)))
    (check-equal? (elisp-package-refused p2) '())
    (check-true (command? (lookup-command "edom-bad-highlight"))))

  ; spec: lisp/elisp-lite#R71
  (test-case "require looks only in the package's own directory"
    (define d (build-path (make-temporary-file "elisp-pkg-~a" 'directory) "edom-main"))
    (make-directory d)
    (write-lib d "edom-helper.el" "(defun edom-helper-x () 42)\n(provide 'edom-helper)\n")
    (define f (write-lib d "edom-main.el"
                         "(require 'edom-helper)\n(defun edom-main-y () (edom-helper-x))\n(provide 'edom-main)\n"))
    (define p (elisp-package-load d))
    (check-equal? (elisp-package-features p) '(edom-main edom-helper))
    (check-equal? (length (elisp-package-files p)) 2)
    (check-equal? (el-call 'edom-main-y) 42)
    (define d2 (make-temporary-file "elisp-pkg-~a" 'directory))
    (define g (write-lib d2 "edom-needs.el" "(require 'edom-not-anywhere)\n(provide 'edom-needs)\n"))
    (check-exn el-signal? (lambda () (elisp-package-load g))))

  ;; The tier 1 libraries, as an owner would load them: dependencies first.
  (with-libraries ("s" "dash" "string-inflection" "move-text" "f" "ht")
    (test-case "the tier 1 libraries load as packages and their commands edit"
      (define (lib name) (build-path (third-party-dir name) (string-append name ".el")))
      (define base (for/list ([n (in-list '("dash" "s" "f" "ht"))]) (elisp-package-load (lib n))))
      ;; dash's font-lock and Info helpers need display functions: its minor mode, and the
      ;; global mode that turns it on in every buffer, are refused.
      (check-equal? (map car (elisp-package-refused (car base)))
                    '("dash-fontify-mode" "global-dash-fontify-mode" "dash-register-info-lookup"))
      (define si (elisp-package-load (lib "string-inflection")))
      (define mt (elisp-package-load (lib "move-text")))
      (define (effect p n) (cadr (assoc n (elisp-package-commands p))))
      (check-equal? (effect si "string-inflection-underscore") 'reversible)
      (check-equal? (effect mt "move-text-down") 'reversible)
      (check-equal? (effect mt "move-text-default-bindings") 'local)
      (check-equal? (run "string-inflection-underscore" "say fooBar now" 6) '("say foo_bar now" 11))
      (check-equal? (run "move-text-down" "a\nb\nc\n" 0) '("b\na\nc\n" 2))
      (check-not-false (assq 'string-inflection-skip-backward-when-done (elisp-package-options si))))))
