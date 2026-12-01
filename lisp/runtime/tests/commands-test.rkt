#lang racket/base
;; End-to-end tests of lisp/examples/commands.rkt: the control-Lisp commands run through the
;; protocol client against the mock core.

(require rackunit
         racket/list
         "../client.rkt"
         "../mock-core.rkt"
         "support.rkt")

(define commands-file (build-path lisp-dir "examples" "commands.rkt"))

;; Run `upcase-word-at-point` on `text` with point at `point` and prefix argument `count` (#f: none).
;; Returns the done result, the text and point afterwards, the round trips and requests the
;; command cost, and the applied batches.
(define (upcase text point [count #f])
  (call-with-session
   #:text text #:point point
   (lambda (m c)
     (load-fresh! commands-file)
     (client-send-ready! c)
     (mock-wait-ready m)
     (define trips (client-round-trips c))
     (define requests (client-requests c))
     (define result (mock-run! m "upcase-word-at-point" #:prefix-arg (or count '())))
     (list result
           (mock-text m)
           (mock-point m)
           (- (client-round-trips c) trips)
           (- (client-requests c) requests)
           (mock-batches m)))))

(define-check (check-upcase text point expected-text expected-point)
  (define got (upcase text point))
  (unless (equal? (take got 3) (list '(ok) expected-text expected-point))
    (fail-check (format "got ~s" (take got 3))))
  (unless (<= (fourth got) 3)
    (fail-check (format "~a round trips" (fourth got))))
  (unless (<= (length (sixth got)) 1)
    (fail-check (format "~a batches" (length (sixth got))))))

(test-case "upcase-word-at-point is registered with effect, docstring, source and key"
  (call-with-session
   (lambda (m c)
     (parameterize ([current-environment-variables
                     (environment-variables-copy (current-environment-variables))])
       (putenv "EDOM_ROOT" (path->string repo-root))
       (load-fresh! commands-file))
     (client-send-ready! c)
     (check-true (mock-wait-ready m))
     (check-equal? (mock-commands m)
                   '(("upcase-word-at-point" reversible
                      "Convert the word at point, or else the next word, to upper case. With a count N, convert N words."
                      "lisp/examples/commands.rkt" 4)))
     (check-equal? (mock-bindings m) '(("global" "C-c u" "upcase-word-at-point"))))))

(test-case "upcase-word-at-point: point inside, at the start of, or right after a word"
  (check-upcase "hello world" 0 "HELLO world" 5)
  (check-upcase "hello world" 2 "HELLO world" 5)
  (check-upcase "hello world" 4 "HELLO world" 5)
  (check-upcase "hello world" 5 "HELLO world" 5)
  (check-upcase "hello world" 6 "hello WORLD" 11)
  (check-upcase "hello world" 11 "hello WORLD" 11)
  (check-upcase "x" 0 "X" 1)
  (check-upcase "x" 1 "X" 1)
  (check-upcase "abc123 d" 1 "ABC123 d" 6))

(test-case "upcase-word-at-point: otherwise the next word after point"
  (check-upcase "hello   world" 6 "hello   WORLD" 13)
  (check-upcase "hello   world" 7 "hello   WORLD" 13)
  (check-upcase "  (foo-bar)" 0 "  (FOO-bar)" 6)
  (check-upcase "foo-bar" 3 "FOO-bar" 3)
  (check-upcase "foo--bar" 4 "foo--BAR" 8)
  (check-upcase "a\n\n  next line" 2 "a\n\n  NEXT line" 9))

(test-case "upcase-word-at-point: nothing to do"
  (check-upcase "" 0 "" 0)
  (check-upcase "hello world  " 12 "hello world  " 12)
  (check-upcase "hello world  " 13 "hello world  " 13)
  (check-upcase " ... " 2 " ... " 2)
  ;; Already upper case: only point moves.
  (check-upcase "HELLO world" 1 "HELLO world" 5))

(test-case "upcase-word-at-point: non-ASCII text"
  (check-upcase "привет мир" 8 "привет МИР" 10)
  (check-upcase "naïve café" 7 "naïve CAFÉ" 10)
  (check-upcase "λx.x" 0 "ΛX.x" 2)
  ;; Upper-casing can change the length: point ends after the new text.
  (check-upcase "die straße ist" 6 "die STRASSE ist" 11)
  (check-upcase "ﬁn de siècle" 1 "FIN de siècle" 3)
  ;; Non-BMP characters count as one position each.
  (check-upcase "😀 word 😀" 0 "😀 WORD 😀" 6)
  (check-upcase "😀😀😀 ok" 3 "😀😀😀 OK" 6)
  (check-upcase "𝒳 Ωmega" 3 "𝒳 ΩMEGA" 7)
  (check-upcase "quote \"it\" \\ back" 7 "quote \"IT\" \\ back" 9))

(define-check (check-upcase-count count text point expected-text expected-point)
  (define got (upcase text point count))
  (unless (equal? (take got 3) (list '(ok) expected-text expected-point))
    (fail-check (format "got ~s" (take got 3))))
  ;; Every batch belongs to the one invoke, so the core makes them one undo step.
  (unless (andmap (lambda (batch) (equal? (car batch) 100)) (sixth got))
    (fail-check (format "batches of other invokes: ~s" (sixth got)))))

(test-case "upcase-word-at-point with a count converts that many words forward"
  (check-upcase-count 2 "one two three four" 0 "ONE TWO three four" 7)
  (check-upcase-count 3 "one two three four" 5 "one TWO THREE FOUR" 18)
  ;; Point right after a word: that word is the first of the N.
  (check-upcase-count 2 "one two three" 3 "ONE TWO three" 7)
  ;; Point between words: the next word is the first.
  (check-upcase-count 2 "one   two, (three) four" 4 "one   TWO, (THREE) four" 17)
  ;; Words are separated by anything that is not a letter or digit, newlines included.
  (check-upcase-count 3 "foo-bar\nbaz qux" 0 "FOO-BAR\nBAZ qux" 11)
  ;; A word that is already upper case counts as one of the N.
  (check-upcase-count 2 "one TWO three" 0 "ONE TWO three" 7)
  (check-upcase-count 2 "ONE TWO three" 0 "ONE TWO three" 7)
  ;; Upper-casing that changes the length does not disturb the words after it.
  (check-upcase-count 3 "die straße ist lang" 4 "die STRASSE IST LANG" 20))

(test-case "upcase-word-at-point with a count of one, or none, is the plain command"
  (for ([count (list #f 1)])
    (check-upcase-count count "hello world" 2 "HELLO world" 5)
    (check-upcase-count count "hello world" 11 "hello WORLD" 11)
    (check-upcase-count count "hello   world" 6 "hello   WORLD" 13)
    (check-upcase-count count "hello world  " 13 "hello world  " 13)
    (check-equal? (sixth (upcase "the quick brown fox" 6 count))
                  '((100 ((delete 4 9) (set-point 4) (insert 4 "QUICK")))))
    (check-equal? (fourth (upcase "the quick brown fox" 6 count)) 2)))

(test-case "upcase-word-at-point with a count larger than the words that remain"
  (check-upcase-count 9 "one two three" 4 "one TWO THREE" 13)
  (check-upcase-count 9 "one two three  " 4 "one TWO THREE  " 13)
  (check-upcase-count 4 "one" 3 "ONE" 3)
  (check-upcase-count 4 "" 0 "" 0)
  (check-upcase-count 4 "one ... " 6 "one ... " 6))

(test-case "upcase-word-at-point with a zero or negative count does nothing"
  (check-upcase-count 0 "one two" 0 "one two" 0)
  (check-upcase-count -1 "one two" 5 "one two" 5)
  (check-equal? (sixth (upcase "one two" 0 0)) '()))

(test-case "upcase-word-at-point costs two round trips and one transaction"
  ;; One window of text, one batch. Point and point-max come with the invoke (protocol 2).
  (define got (upcase "the quick brown fox" 6))
  (check-equal? (take got 3) (list '(ok) "the QUICK brown fox" 9))
  (check-equal? (fourth got) 2 "round trips")
  (check-equal? (fifth got) 2 "requests")
  (check-equal? (sixth got) '((100 ((delete 4 9) (set-point 4) (insert 4 "QUICK")))))
  ;; No word: one query and no batch. Empty buffer: nothing to ask.
  (define none (upcase "the quick   " 11))
  (check-equal? (list (fourth none) (sixth none)) '(1 ()))
  (check-equal? (fourth (upcase "" 0)) 0)
  ;; The cost does not grow with the buffer.
  (define big (string-append (make-string 100000 #\space) "word" (make-string 100000 #\space)))
  (define got-big (upcase big 100002))
  (check-equal? (second got-big)
                (string-append (make-string 100000 #\space) "WORD" (make-string 100000 #\space)))
  (check-equal? (fourth got-big) 2))

; spec: lisp/control-library#R8
(test-case "upcase-word-at-point on a word longer than the scan window"
  (define word (make-string 3000 #\a))
  (define got (upcase (string-append "  " word "  ") 1500))
  (check-equal? (take got 3)
                (list '(ok) (string-append "  " (make-string 3000 #\A) "  ") 3002))
  (check-equal? (length (sixth got)) 1)
  (check-true (<= (fourth got) 12)))

(test-case "upcase-word-at-point twice in a row moves through the text"
  (call-with-session
   #:text "one two three" #:point 0
   (lambda (m c)
     (load-fresh! commands-file)
     (check-equal? (mock-run! m "upcase-word-at-point") '(ok))
     (check-equal? (list (mock-text m) (mock-point m)) '("ONE two three" 3))
     ;; Point is now right after ONE, so that word is chosen again; step off it first.
     (mock-set-buffer! m (mock-text m) 4)
     (check-equal? (mock-run! m "upcase-word-at-point") '(ok))
     (check-equal? (list (mock-text m) (mock-point m)) '("ONE TWO three" 7))
     (check-equal? (map car (mock-batches m)) '(101 100)))))
