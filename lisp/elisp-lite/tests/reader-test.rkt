#lang racket/base
(module+ test
  (require rackunit
           "util.rkt"
           "../main.rkt"
           "../read.rkt"
           "../core.rkt")

  (define (rd s) (el-read s))

  ; spec: lisp/elisp-lite#R1
  (test-case "atoms"
    (check-equal? (rd "42") 42)
    (check-equal? (rd "-7") -7)
    (check-equal? (rd "+7") 7)
    (check-equal? (rd "1.") 1)
    (check-equal? (rd "1.5") 1.5)
    (check-equal? (rd ".5") 0.5)
    (check-equal? (rd "-1.5e3") -1500.0)
    (check-equal? (rd "1e3") 1000.0)
    (check-equal? (rd "#x1F") 31)
    (check-equal? (rd "#b101") 5)
    (check-equal? (rd "#o17") 15)
    (check-equal? (rd "1.0e+INF") +inf.0)
    (check-equal? (rd "foo") 'foo)
    (check-equal? (rd "nil") '())
    (check-equal? (rd "t") 't)
    (check-equal? (rd ":key") (string->symbol ":key"))
    (check-equal? (rd "1+") (string->symbol "1+"))
    (check-equal? (rd "-") '-)
    (check-equal? (rd "s-blank?") (string->symbol "s-blank?"))
    (check-equal? (rd "-->") (string->symbol "-->"))
    (check-equal? (rd "foo\\ bar") (string->symbol "foo bar"))
    (check-equal? (rd "\\123") (string->symbol "123")))

  (test-case "symbols are case sensitive"
    (check-not-equal? (rd "Foo") (rd "foo")))

  ; spec: lisp/elisp-lite#R1, lisp/elisp-lite#R2
  (test-case "characters"
    (check-equal? (rd "?a") 97)
    (check-equal? (rd "?\\n") 10)
    (check-equal? (rd "?\\t") 9)
    (check-equal? (rd "?\\s") 32)
    (check-equal? (rd "?\\\\") 92)
    (check-equal? (rd "?\\(") 40)
    (check-equal? (rd "?(") 40)
    (check-equal? (rd "?\\C-a") 1)
    (check-equal? (rd "?\\^I") 9)
    (check-equal? (rd "?\\M-a") (+ 97 (expt 2 27)))
    (check-equal? (rd "?\\x41") 65)
    (check-equal? (rd "?\\u00e9") 233)
    (check-equal? (rd "?\\101") 65)
    (check-equal? (rd "?é") 233)
    (check-equal? (rd "(?a ?b)") '(97 98)))

  ; spec: lisp/elisp-lite#R1, lisp/elisp-lite#R2
  (test-case "strings"
    (check-equal? (rd "\"abc\"") "abc")
    (check-equal? (rd "\"a\\nb\\t\\\"q\\\"\\\\\"") "a\nb\t\"q\"\\")
    (check-equal? (rd "\"\\x41\\ B\"") "AB")
    (check-equal? (rd "\"\\u00e9\"") "é")
    (check-equal? (rd "\"a\\\nb\"") "ab")
    (check-equal? (rd "\"\\e\"") "\u001b")
    (check-false (immutable? (rd "\"abc\"")) "string literals are mutable"))

  ; spec: lisp/elisp-lite#R1
  (test-case "lists, dotted pairs, vectors"
    (check-equal? (rd "(a b c)") '(a b c))
    (check-equal? (rd "(a . b)") '(a . b))
    (check-equal? (rd "(a b . c)") '(a b . c))
    (check-equal? (rd "()") '())
    (check-equal? (rd "(a (b) [c 1])") (list 'a '(b) (vector 'c 1)))
    (check-equal? (rd "[1 2 3]") (vector 1 2 3))
    (check-false (immutable? (rd "[1 2 3]"))))

  ; spec: lisp/elisp-lite#R1
  (test-case "quote forms"
    (check-equal? (rd "'a") '(quote a))
    (check-equal? (rd "#'car") '(function car))
    (check-equal? (rd "`(a ,b ,@c)")
                  (list bq-symbol (list 'a (list unquote-symbol 'b) (list splice-symbol 'c)))))

  ; spec: lisp/elisp-lite#R1
  (test-case "comments and whitespace"
    (check-equal? (el-read-all "; c\n(a) ; d\n b ;; e") '((a) b))
    (check-equal? (el-read-all "") '()))

  ; spec: lisp/elisp-lite#R1
  (test-case "other # syntax"
    (check-true (symbol? (rd "#:foo")))
    (check-false (symbol-interned? (rd "#:foo")))
    (check-equal? (hash-ref (rd "#s(hash-table test equal data (\"k\" 1))") "k") 1))

  ; spec: lisp/elisp-lite#R4
  (test-case "source lines are recorded for lists"
    (define forms (el-read-all "(a)\n\n(b\n (c))" #:line 10))
    (check-equal? (hash-ref form-lines (car forms)) 10)
    (check-equal? (hash-ref form-lines (cadr forms)) 12)
    (check-equal? (hash-ref form-lines (cadr (cadr forms))) 13))

  ; spec: lisp/elisp-lite#R3
  (test-case "read errors"
    (check-el-error "(read \"(a b\")" 'end-of-file)
    (check-el-error "(read \")\")" 'invalid-read-syntax)
    (check-el-error "(read \"\")" 'end-of-file))

  (test-case "printer round trip"
    (for ([s '("(a b . c)" "[1 \"two\" (3)]" "(quote x)" "\"a\\\"b\\\\\"" "1.5" "-0.0" "(a . (b . nil))")])
      (check-equal? (rd (el->string (rd s))) (rd s)))
    (check-el "'(quote a)" "'a")
    (check-el "'(function a)" "#'a")
    (check-el "(list 1.0 100.0 1e21 0.1 -1.5 1e-7 123456789.123)" "(1.0 100.0 1e+21 0.1 -1.5 1e-07 123456789.123)")
    (check-el "(intern \"a b\")" "a\\ b")
    (check-el "(intern \"1\")" "\\1")
    (check-el "(make-hash-table)" "#s(hash-table test eql)")))
