#lang racket/base
;; The wire form of every query and operation (decision 0183): protocol/tests/golden/operations.txt
;; holds them as the Rust writer writes them (protocol/src/message/golden.rs), and the Racket
;; encoders must build the same messages, byte for byte. Neither side rewrites the file: a
;; change to it is a change of the wire.

(require rackunit
         racket/file
         racket/runtime-path
         racket/string
         "../wire.rkt")

(define-runtime-path golden "../../../protocol/tests/golden/operations.txt")

(define queries
  (list '(buffer-substring 3 9)
        '(point)
        '(point-max)
        '(char-after 4)
        '(rev)
        '(text-property 2 "face")
        '(position)
        '(position-at 5)
        '(offset-of 14 3)
        '(focus)
        '(document)
        '(node 13)
        '(text 9)
        '(element-by-id 2 "main")
        '(buffers)
        '(packages)
        '(setting "fill-column")
        '(setting-type "display-line-numbers-type")
        '(major-mode)
        '(library-approval "/home/me/.edom/elisp/s.el")
        '(region)
        '(search "tw\\(o\\)" 0 () #f)
        '(search "two" 17 3 #t)
        '(looking-at "on" 0)
        '(looking-back "e" 3 0)
        '(forward-line 4 -1)
        '(line-end 4)
        '(line-number 4)
        '(count-lines 0 8)
        '(overlay 3)
        '(elements () (role "heading") ("id") 100 ())
        '(elements 9 (tag "a" "button") () 2 31)))

(define ops
  (list (op-insert 0 "a \"word\"\n")
        (op-delete 8 12)
        (op-set-point 12)
        (op-set-prop 8 12 "face" "bold")
        (op-set-prop 8 12 "face" '())
        (op-set-position 14 3)
        (op-set-position '(new 0) 0)
        (op-insert-node 9 0 '(element "p" (("class" "note")) "see " (element "b" () (text "this"))))
        (op-insert-node '(new 0) #f "tail")
        (op-remove-node 15)
        (op-move-node 14 '(new 0) #f)
        (op-move-node '(new 1) 2 2)
        (op-set-attr '(new 0) "id" "n")
        (op-set-attr 16 "id" #f)))

(define first-messages
  (append
   (for/list ([get (in-list queries)] [id (in-naturals 1)])
     (query-message id 7 get))
   (for/list ([op (in-list ops)] [id (in-naturals (add1 (length queries)))])
     (ops-message id #f 7 (list op)))))

;; What later versions added, numbered after the first lines (protocol/src/message/golden.rs's
;; later_samples): version 26's query and requests (decision 0184), 27's advice (decision
;; 0185), 28's hooks and services (decision 0186), 29's api-info (decision 0193).
(define later
  (let ([n (add1 (length first-messages))])
    (list (query-message n 7 '(fboundp "magit-get-current-branch"))
          (define-function-message (+ n 1) "toy-greet" 'reversible "Greet NAME." "/home/me/toy.rkt" 4
                                   "/home/me/toy.rkt")
          (call-message (+ n 2) 9 "toy-greet" '("Ada" 2))
          (call-message (+ n 3) #f "edom-tally-count" '() "/home/me/.edom/init.rkt")
          (done-ok-message 9 '("hi" #t))
          (done-ok-message 10)
          ;; Version 27 (decision 0185): advice's label and source; without them as before.
          (advise-message (+ n 4) "forward-char" 'command 'around 7 "twice" "/home/me/init.rkt"
                          #:depth -50 #:label "loud" #:source "/home/me/init.rkt:4")
          (advise-message (+ n 5) "toy-helper" 'function 'before 8)
          ;; Version 28 (decision 0186): hooks of the registry and services from Lisp.
          (query-message (+ n 6) 7 '(hookp "tally-counted-functions"))
          (define-hook-message (+ n 7) "toy-done-functions" "Run when toy is done, with what it did."
                               '("what") #:package "/home/me/toy.rkt")
          (define-hook-message (+ n 8) "owner-secret-functions" "Only for the owner." '()
                               #:owner-only? #t)
          (run-hook-message (+ n 9) 9 "toy-done-functions" '("ping") "/home/me/toy.rkt")
          (provide-service-message (+ n 10) "annotate" "toy-annotate" "/home/me/toy.rkt")
          (service-set-message (+ n 11) #f "mode-name" 3 "Toy")
          (service-set-message (+ n 12) 9 "url-keywords" #f '(("ow" "https://owl.example/?q=%s"))
                               "/home/me/toy.rkt")
          ;; Version 29 (decision 0193): the catalogue as data.
          (query-message (+ n 13) 7 '(api-info)))))

(define messages (append first-messages later))

;; spec: packages/model#R79
(test-case "every query and operation is written as the core writes it"
  (define lines (string-split (file->string golden) "\n"))
  (check-equal? (length lines) (length messages))
  (for ([line (in-list lines)] [message (in-list messages)])
    (check-equal? (datum->wire-string message) line)))

(test-case "a query that is not one is refused before it is sent"
  (for ([get (in-list '((point 1)
                        (buffer-substring 1)
                        (buffer-substring 1 "2")
                        (char-after -1)
                        (search "x" 0 () 1)
                        (search "x" 0 "3" #f)
                        (forward-line 4 "1")
                        (forward-line -4 1)
                        (elements () (class "x") () 1 ())
                        (elements () (role x) () 1 ())
                        (elements () (role "x") ("id") -1 ())
                        (setting fill-column)
                        (unknown)
                        ()))])
    (check-exn exn:fail:contract? (lambda () (query-message 1 7 get)) (format "~s" get))))

(test-case "an operation's arguments are checked as before"
  (define (message thunk)
    (with-handlers ([exn:fail:contract? exn-message]) (thunk) #f))
  (check-regexp-match #rx"^op-insert: contract violation\n  expected: position"
                      (message (lambda () (op-insert -1 "x"))))
  (check-regexp-match #rx"^op-insert: contract violation\n  expected: string[?]"
                      (message (lambda () (op-insert 0 'x))))
  (check-regexp-match #rx"^op-set-prop: contract violation\n  expected: wire-value[?]"
                      (message (lambda () (op-set-prop 0 1 "face" 'bold))))
  (check-regexp-match #rx"^op-set-position: contract violation\n  expected: offset"
                      (message (lambda () (op-set-position 1 -1))))
  (check-regexp-match #rx"^op-insert-node: contract violation\n  expected: node"
                      (message (lambda () (op-insert-node "x" #f "t"))))
  (check-regexp-match #rx"^op-insert-node: contract violation\n  expected: index or #f"
                      (message (lambda () (op-insert-node 1 -2 "t"))))
  (check-regexp-match #rx"^node-content: contract violation\n  expected: node content"
                      (message (lambda () (op-insert-node 1 #f 5))))
  (check-regexp-match #rx"^op-move-node: contract violation\n  expected: index or #f"
                      (message (lambda () (op-move-node 1 2 'x))))
  (check-regexp-match #rx"^op-set-attr: contract violation\n  expected: string or #f"
                      (message (lambda () (op-set-attr 1 "id" 3)))))
