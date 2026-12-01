#lang racket/base
;; Tests for evaluating control Lisp text (lisp/init/eval.rkt, decision 0040) without a core:
;; definitions, values, errors with their lines, what the reader and `require` refuse, and
;; the variables describe-variable lists.

(require rackunit
         racket/string
         runtime/api
         runtime/variables
         "../eval.rkt"
         ;; Defines `zappable` at the top of a control module.
         "../page-commands.rkt")

(define (evaluate text #:what [what "buffer"] #:line [line 1])
  (control-eval-text what text #f "*test*" line))

(define (failure text #:line [line 1])
  (with-handlers ([exn:fail? exn-message]) (evaluate text #:line line) #f))

; spec: lisp/control-language#R24, lisp/control-language#R25, lisp/control-language#R65
; spec: lisp/control-language#R67
(test-case "a buffer's forms define commands, keys and variables"
  (define bound '())
  (parameterize ([current-binding-sink (lambda args (set! bound (cons args bound)))]
                 [current-buffer-backend (make-string-buffer "")])
    (check-equal?
     (evaluate "#lang control\n(define width 41)\n(define-command test-hi \"Hi.\" (insert \"hi\"))\n(leader \"z\" test-hi)\n(add1 width)")
     "Evaluated 4 forms of *test* => 42")
    (define cmd (lookup-command "test-hi"))
    (check-equal? (list (command-source-file cmd) (command-source-line cmd) (command-doc cmd))
                  '("*test*" 3 "Hi."))
    ((command-proc cmd))
    (check-equal? (string-buffer-contents (current-buffer-backend)) "hi"))
  (check-equal? bound '(("evil-leader" "SPC z" "test-hi")))
  (check-equal? (evaluate "(list width \"a\")" #:what "sexp") "=> '(41 \"a\")")
  (check-equal? (evaluate "(void)" #:what "expression") "=> #<void>")
  (check-equal? (describe-variable-text "width")
                "width is a variable of the control Lisp, defined at *test*:2. Value: 41")
  (evaluate "(set! width 7)")
  (check-true (string-suffix? (describe-variable-text "width") "Value: 7"))
  (check-false (describe-variable-text "test-hi"))
  (check-false (member "test-hi" (variable-names))))

; spec: lisp/control-language#R24, lisp/control-language#R25
(test-case "a variable of a control module is noted with its file and line"
  (define v (lookup-variable "zappable"))
  (check-true (and v #t))
  (check-true (string-suffix? (variable-file v) "page-commands.rkt"))
  (check-equal? (variable-line v) 7)
  (check-true (pair? ((variable-value v)))))

; spec: lisp/control-language#R2, lisp/control-language#R3, lisp/control-language#R66
(test-case "an error says the line of the form, or of the read error; earlier forms stay"
  (check-equal? (failure "(define before 1)\n\n(car '())\n(define after 2)" #:line 10)
                "*test*:12: car: contract violation\n  expected: pair?\n  given: '()")
  (check-true (and (lookup-variable "before") #t))
  (check-false (lookup-variable "after"))
  (check-equal? (failure "(define x 1)\n(leader \"z\"")
                "*test*:2: read-syntax: expected a `)` to close `(`")
  (check-false (lookup-variable "x") "a read error evaluates nothing")
  (check-equal? (failure "  ") "*test*:1: nothing to evaluate"))

; spec: lisp/control-language#R2, lisp/control-language#R10a
(test-case "nothing but the control language"
  (check-true (string-contains? (failure "#reader racket/base 1") "`#reader` not enabled"))
  (check-equal? (failure "#lang racket/base\n1")
                "*test*:1: eval: #lang racket/base: only the control Lisp (#lang control) is evaluated")
  (check-true (string-contains? (failure "(require \"x.rkt\")")
                                "evaluated code requires only files of the owner's configuration directory"))
  (check-true (string-contains? (failure "(require racket/system)") "require: expected string")))

; spec: input/evil#R144, input/evil#R146
(test-case "the expression register's value is text, bounded, and a failure says why"
  (check-equal? (expression-value "(* 6 7)") "42")
  (check-equal? (expression-value "\"abc\"") "abc")
  (check-equal? (expression-value "#\\x") "x")
  (check-equal? (expression-value "(void)") "")
  (check-equal? (expression-value "(define kept 3) (+ kept 1)") "4")
  (define (why text) (with-handlers ([exn:fail? exn-message]) (expression-value text) #f))
  (check-true (string-contains? (why "(car '())") "car: contract violation"))
  (check-equal? (why "") "nothing to evaluate")
  (check-true (string-contains? (why (format "~s" (make-string 70000 #\a))) "longer than 64 KiB"))
  (check-true (string-contains? (why "(") "expected a `)`")))
