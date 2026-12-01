#lang racket/base
;; Regression floor for the third-party suites, and the demo commands in lisp/init. Both need
;; third_party/, which is fetched rather than committed; without it these tests are skipped.

(module+ test
  (require rackunit
           racket/runtime-path
           racket/list
           "util.rkt"
           "../main.rkt"
           "../suite.rkt"
           "../../runtime/api.rkt")

  (define-runtime-path commands-module "../../examples/elisp-commands.rkt")

  ;; The pass counts reached so far. Raise them when more tests pass; never lower them.
  (define s-pass-floor 72)
  (define dash-pass-floor 178)

  (define (failures summary)
    (for/list ([r (in-list (append (suite-summary-fail summary) (suite-summary-out-of-scope summary)))])
      (format "~a: ~a" (ert-result-name r) (ert-result-message r))))

  (with-libraries ("s")
    ; spec: lisp/elisp-lite#R94, lisp/elisp-lite#R95
    (test-case "s.el suite does not regress"
      (define summary (run-library-suite "s"))
      (check-equal? (suite-summary-load-errors summary) '())
      (check-true (>= (length (suite-summary-pass summary)) s-pass-floor)
                  (format "s.el: ~a passed, expected at least ~a; not passing: ~a"
                          (length (suite-summary-pass summary)) s-pass-floor (failures summary))))

    (test-case "s.el functions are callable from Racket"
      (check-equal? (el-call 's-snake-case "someWordsHere") "some_words_here")
      (check-equal? (el-call 's-join "-" '("a" "b")) "a-b")
      (check-true (procedure? (el-function 's-trim)))))

  (with-libraries ("dash")
    ; spec: lisp/elisp-lite#R94, lisp/elisp-lite#R95
    (test-case "dash.el suite does not regress"
      (define summary (run-library-suite "dash"))
      (check-equal? (suite-summary-load-errors summary) '())
      (check-true (>= (length (suite-summary-pass summary)) dash-pass-floor)
                  (format "dash.el: ~a passed, expected at least ~a; not passing: ~a"
                          (length (suite-summary-pass summary)) dash-pass-floor (failures summary))))

    (test-case "dash.el functions and anaphoric macros work"
      (check-equal? (el-call '-map add1 '(1 2 3)) '(2 3 4))
      (check-equal? (el-eval-string "(--map (* it it) '(1 2 3))") '(1 4 9))
      (check-equal? (el-eval-string "(-let (((a b) '(1 2))) (+ a b))") 3)))

  ;; Tier 1 libraries (docs/design/decisions/elisp-lite.md C-14). The f.el tests that do not pass need
  ;; processes (`call-process` to run chmod) or ert-async, both outside tier 1.
  ;; The coverage corpus (decision 0105): GNU Emacs 30.1's suites for the libraries
  ;; elisp-lite provides itself, and widely used libraries with suites of their own.
  (for ([floor (in-list '(("f" . 218) ("ht" . 41) ("string-inflection" . 21) ("move-text" . 4)
                          ("compat" . 144) ("ts" . 34) ("xr" . 24) ("yaml" . 4)
                          ("cond-let" . 14) ("llama" . 4)
                          ("seq" . 52) ("map" . 61) ("pcase" . 9) ("subr-x" . 44)
                          ("cl-lib" . 42) ("cl-seq" . 13) ("cl-extra" . 8) ("gv" . 3)
                          ;; The gate suites of C-22 (fns takes about 20 s: one test
                          ;; runs to the time limit).
                          ("buffer" . 3) ("editfns" . 8) ("textprop" . 1) ("fns" . 36)
                          ("data" . 26) ("keymap" . 11) ("minibuf" . 30) ("casefiddle" . 2)
                          ("subr" . 10) ("simple" . 3) ("files" . 13) ("thingatpt" . 9)
                          ("eieio" . 1)))])
    (define name (car floor))
    (with-libraries (name)
      ; spec: lisp/elisp-lite#R94, lisp/elisp-lite#R95
      (test-case (format "~a suite does not regress" name)
        (define summary (run-library-suite name))
        (check-true (>= (length (suite-summary-pass summary)) (cdr floor))
                    (format "~a: ~a passed, expected at least ~a; not passing: ~a"
                            name (length (suite-summary-pass summary)) (cdr floor)
                            (failures summary))))))

  (with-libraries ("s")
    (test-case "demo commands edit a string buffer"
      ;; Other test modules may have cleared the shared registry, so register again.
      (define reload! (dynamic-require commands-module 'elisp-lite-reload!))
      (reload!)
      (define (run name text point)
        (define b (make-string-buffer text point))
        (parameterize ([current-buffer-backend b])
          ((command-proc (lookup-command name)))
          (list (string-buffer-contents b) (buffer-point))))

      (define c (lookup-command "snake-case-word"))
      (check-true (command? c))
      (check-equal? (command-effect c) 'reversible)
      (check-regexp-match #rx"snake_case" (command-doc c))
      (check-regexp-match #rx"elisp-commands[.]rkt$" (command-source-file c))
      (check-true (> (command-source-line c) 10))
      (check-not-false (member '("global" "C-c s" "snake-case-word") (recorded-bindings)))

      ;; Point at the end of the word, in the middle of it, and at its start.
      (check-equal? (run "snake-case-word" "say helloWorld" 14) '("say hello_world" 15))
      (check-equal? (run "snake-case-word" "say helloWorld now" 9) '("say hello_world now" 15))
      (check-equal? (run "snake-case-word" "fooBarBaz x" 0) '("foo_bar_baz x" 11))
      (check-equal? (run "snake-case-word" "already_snake" 13) '("already_snake" 13))
      (check-exn el-signal? (lambda () (run "snake-case-word" "  " 1)))

      ;; With a prefix argument N from the invoke context: N words forward.
      (define (run-n n text point)
        (parameterize ([current-invoke-context (invoke-context n '())])
          (run "snake-case-word" text point)))
      (check-equal? (run-n 1 "say helloWorld now" 9) '("say hello_world now" 15))
      (check-equal? (run-n 1 "already_snake" 13) '("already_snake" 13))
      (check-equal? (run-n 2 "fooBar bazQux lastOne" 0) '("foo_bar baz_qux lastOne" 15))
      (check-equal? (run-n 3 "x fooBar, (bazQux) lastOne" 5) '("x foo_bar, (baz_qux) last_one" 29))
      ;; An unchanged word counts as one of the N.
      (check-equal? (run-n 2 "plain fooBar bazQux" 0) '("plain foo_bar bazQux" 13))
      ;; Fewer than N words remain, with and without text after the last one.
      (check-equal? (run-n 9 "one fooBar bazQux" 6) '("one foo_bar baz_qux" 19))
      (check-equal? (run-n 9 "one fooBar bazQux. " 6) '("one foo_bar baz_qux. " 21))
      (check-equal? (run-n 0 "fooBar" 0) '("fooBar" 0))
      (check-equal? (run-n -1 "fooBar" 0) '("fooBar" 0))
      (check-exn el-signal? (lambda () (run-n 2 "  " 1)))

      (when (library-available? "dash")
        (check-true (command? (lookup-command "reverse-words-line")))
        (check-not-false (member '("global" "C-c d" "reverse-words-line") (recorded-bindings)))
        (check-equal? (run "reverse-words-line" "one two three\nnext line" 5)
                      '("three two one\nnext line" 13))
        (check-equal? (run "reverse-words-line" "a\nb c" 3) '("a\nc b" 5))))))
