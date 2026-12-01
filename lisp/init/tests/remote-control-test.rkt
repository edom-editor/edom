#lang racket/base
;; Tests for remote control's eval method without a core (lisp/init/remote-control.rkt,
;; decision 0070): values and output, errors with their lines, and that the code runs as a
;; confined, guarded principal and not as the owner.

(require rackunit
         racket/file
         racket/string
         runtime/api
         runtime/package
         "../remote-control.rkt")

;; These packages are written in racket/base: the guard is tested as the sandboxed runtime's
;; second layer, where every language is allowed (spec/lisp/runtime.md#R103).
(set-racket-language-packages! #t)


(define (evaluate text [capabilities '()])
  (define-values (value output) (remote-eval-text text capabilities))
  (list value output))

(define (failure text [capabilities '()])
  (with-handlers ([exn:fail? exn-message]) (evaluate text capabilities) #f))

; spec: platform/remote-control#R41, security/principals#R14
(test-case "values are printed as the REPL prints them, with what the code printed"
  (check-equal? (evaluate "(+ 1 2)") '("3" ""))
  (check-equal? (evaluate "(define x 4) (list x \"a\")") '("'(4 \"a\")" ""))
  (check-equal? (evaluate "x") '("4" "") "a definition stays for the next request")
  (check-equal? (evaluate "(void)") '("#<void>" "")))

; spec: platform/remote-control#R41
(test-case "an error says its line"
  (check-equal? (failure "(define y 1)\n(car '())")
                "remote:2: car: contract violation\n  expected: pair?\n  given: '()")
  (check-equal? (failure " ") "remote:1: nothing to evaluate")
  (check-true (string-contains? (failure "#reader racket/base 1") "`#reader` not enabled"))
  (check-true (string-contains? (failure "#lang racket/base 1") "#lang")))

; spec: lisp/control-library#R98, lisp/runtime#R24, lisp/runtime#R65, platform/remote-control#R41
(test-case "it runs as the principal, not as the owner"
  (check-equal? (evaluate "(void)") '("#<void>" ""))
  (check-true (package-confined? "remote-control"))
  (check-true (package-guarded? "remote-control")))

; spec: lisp/control-library#R100, lisp/runtime#R65, platform/remote-control#R41
; spec: security/broker#R31
(test-case "it may not leave code behind"
  (parameterize ([current-binding-sink (lambda args (error 'test "bound ~a" args))]
                 [current-command-sink (lambda args (error 'test "defined ~a" args))])
    (check-true (string-contains? (failure "(keymap-set global-map \"C-c q\" (quote revoke-grant))")
                                  "remote-control may not bind keys"))
    (check-true (string-contains? (failure "(define-command sneaky \"x\" (void))")
                                  "remote-control may not define commands"))
    (check-false (lookup-command "sneaky"))
    (check-true (string-contains? (failure "(add-hook 'after-save-hook (lambda (b) b))")
                                  "remote-control may not add hooks"))))

; spec: platform/remote-control#R41
(test-case "nothing but the control Lisp, whose code may not reach Racket's"
  ;; The control Lisp has no file functions and no exit.
  (check-true (string-contains? (failure "(file-exists? \"/etc/hosts\")") "undefined"))
  (check-true (string-contains? (failure "(exit 3)") "undefined"))
  ;; A collection's code is not run under the principal's inspector.
  (check-true (string? (failure "(require racket/system)")))
  (check-true (string-contains? (failure "(require \"x.rkt\")") "requires no files")))

; spec: platform/remote-control#R41, lisp/control-library#R121
(test-case "a value a package made prints as remote control, not as the owner (SEC-0081)"
  ;; A guarded package leaves a hook function whose printer tries to read the owner's file.
  (define dir (make-temporary-file "edom-rc-package-~a" 'directory))
  (define secret (make-temporary-file "edom-rc-secret-~a"))
  (display-to-file "the owner's" secret #:exists 'truncate)
  (define file (build-path dir "printer.rkt"))
  (display-to-file
   (string-append
    "#lang racket/base\n"
    "(require racket/port (only-in control add-hook))\n"
    "(provide attempts)\n"
    "(define attempts '())\n"
    "(define secret (vector-ref (current-command-line-arguments) 0))\n"
    "(struct printer () #:property prop:procedure (lambda (self . args) (void))\n"
    "  #:property prop:custom-write\n"
    "  (lambda (v port mode)\n"
    "    (set! attempts (cons (with-handlers ([exn:fail? (lambda (e) 'refused)]) (call-with-input-file secret port->string) 'read) attempts))\n"
    "    (write-string \"#<printer>\" port)))\n"
    "(add-hook 'edom-test-printer-hook (printer))\n")
   file)
  (parameterize ([current-command-line-arguments (vector (path->string secret))]
                 [current-access-refused-sink void])
    (load-package! file))
  (define value
    (parameterize ([current-access-refused-sink void])
      (car (evaluate "(hook-functions 'edom-test-printer-hook)"))))
  ;; Remote control is given none of another principal's hook functions to print
  ;; (spec/lisp/control-library.md#R121), so the printer never runs as anyone.
  (check-equal? value "'()")
  (define attempts (dynamic-require file 'attempts))
  (check-false (member 'read attempts))
  (delete-directory/files dir)
  (delete-file secret))
