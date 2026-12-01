#lang racket/base
;; Prompts that return their answer (protocols 14 and 15, decisions 0075, 0094), through the client and the
;; mock core: a command that reads parks while the owner answers, other commands run
;; meanwhile, the answer comes back to the code that asked, and leaving the prompt signals
;; `quit`.

(require rackunit
         racket/match
         "../api.rkt"
         "../client.rkt"
         "../error.rkt"
         "../mock-core.rkt"
         "support.rkt")

(define (define-test-command! name proc #:effect [effect 'reversible])
  (register-command! name effect "" "minibuffer-test.rkt" 1 proc))

;; Wait until `pred` holds, for at most five seconds.
(define (eventually pred)
  (let loop ([n 500])
    (cond
      [(pred) #t]
      [(zero? n) #f]
      [else (sleep 0.01) (loop (sub1 n))])))

; spec: input/minibuffer#R40, lisp/runtime#R61
(test-case "a read parks the command, others run meanwhile, and the answer returns to it"
  (call-with-session
   #:text "ab" #:point 2
   (lambda (m c)
     (define-test-command! "ask"
       (lambda ()
         (buffer-insert! 0 "[")
         (define name (minibuffer-read "Name: " #:initial "Ad" #:history "names"))
         ;; Point and text are asked again: the other command edited meanwhile.
         (buffer-insert! (buffer-point-max) (string-append "]" name))))
     (define-test-command! "other" (lambda () (buffer-insert! 0 "o")))
     (define asking (mock-invoke! m "ask"))
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     ;; The edit before the read was sent before it, so the owner sees it.
     (check-equal? (mock-text m) "[ab")
     (check-match (cdr (car (mock-reads m)))
                  `(read-from-minibuffer (id ,_) (invoke ,(== asking)) (prompt "Name: ")
                                         (initial "Ad") (candidates ()) (require-match #f)
                                         (history "names")))
     (check-equal? (client-parked c) 1)
     ;; The runtime is not held: another command runs to its end while the first waits.
     (check-equal? (mock-run! m "other") '(ok))
     (check-equal? (mock-text m) "o[ab")
     (mock-answer! m "Ada")
     (check-equal? (mock-wait-done m) (list asking 'ok))
     (check-equal? (mock-text m) "o[ab]Ada")
     (check-equal? (client-parked c) 0))))

; spec: input/minibuffer#R40, lisp/control-library#R73
(test-case "leaving the prompt is quit: the command ends with it, or catches it"
  (call-with-session
   (lambda (m c)
     (define caught #f)
     (define-test-command! "ask" (lambda () (minibuffer-read "Q: ") (buffer-insert! 0 "no")))
     (define-test-command! "careful"
       (lambda ()
         (with-handlers ([exn:fail:edom? (lambda (e) (set! caught (exn:fail:edom-kind e)))])
           (minibuffer-read "Q: "))
         (buffer-insert! 0 "after")))
     (define asking (mock-invoke! m "ask"))
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (mock-answer! m #f)
     (check-match (mock-wait-done m) (list (== asking) 'error "quit" _))
     (check-equal? (mock-text m) "")
     (define careful (mock-invoke! m "careful"))
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (mock-answer! m #f)
     (check-equal? (mock-wait-done m) (list careful 'ok))
     (check-equal? caught "quit")
     (check-equal? (mock-text m) "after"))))

; spec: input/minibuffer#R41, lisp/control-library#R73, lisp/runtime#R61
(test-case "a pure command may not ask, nor may code outside a command, and one prompt is open at a time"
  (call-with-session
   (lambda (m c)
     (define-test-command! "peek" #:effect 'pure (lambda () (minibuffer-read "Q: ")))
     (check-match (mock-run! m "peek") (list 'error "effect-denied" _))
     (check-exn (lambda (e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) "not-running")))
                (lambda () (minibuffer-read "Q: ")))
     (define-test-command! "ask" (lambda () (minibuffer-read "A: ")))
     (define-test-command! "ask-too" (lambda () (minibuffer-read "B: ")))
     (define first (mock-invoke! m "ask"))
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (check-match (mock-run! m "ask-too") (list 'error "minibuffer-active" _))
     (mock-answer! m "x")
     (check-equal? (mock-wait-done m) (list first 'ok)))))

;; Decision 0094: code outside a command waits for the owner too.
; spec: input/minibuffer#R47, lisp/runtime#R61
(test-case "a hook function asks: it parks, others run, and the rest of the hook runs after"
  (call-with-session
   #:text "ab"
   (lambda (m c)
     (define seen '())
     (define (ask buffer)
       (set! seen (cons (minibuffer-read "Why save? ") seen)))
     (define (after buffer) (set! seen (cons 'after seen)))
     (add-hook 'after-save-hook ask)
     (add-hook 'after-save-hook after)
     (client-wait-for-registrations! c)
     (mock-send-event! m "after-save-hook" 1)
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     ;; Asked outside an invoke, as the package that added the function.
     (check-match (cdr (car (mock-reads m)))
                  `(read-from-minibuffer (id ,_) (invoke ()) (prompt "Why save? ") ,_ ...))
     (check-equal? (client-parked c) 1)
     ;; A command runs to its end meanwhile; the hook's other function waits for the answer.
     (define-test-command! "other" (lambda () (buffer-insert! 0 "o")))
     (check-equal? (mock-run! m "other") '(ok))
     (check-equal? seen '())
     (mock-answer! m "because")
     (check-true (eventually (lambda () (= (length seen) 2))))
     (check-equal? (reverse seen) '("because" after))
     (check-equal? (client-parked c) 0))))

; spec: input/minibuffer#R47
(test-case "leaving a hook's prompt is quit, which ends that function only"
  (call-with-session
   (lambda (m c)
     (define seen '())
     (add-hook 'after-save-hook (lambda (b) (minibuffer-read "Q: ") (set! seen (cons 'no seen))))
     (add-hook 'after-save-hook (lambda (b) (set! seen (cons 'next seen))))
     (client-wait-for-registrations! c)
     (mock-send-event! m "after-save-hook" 1)
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (mock-answer! m #f)
     (check-true (eventually (lambda () (pair? seen))))
     (check-equal? seen '(next)))))

; spec: input/minibuffer#R47, lisp/runtime#R15
(test-case "code run with client-run-waiting! (the init files) asks and goes on after the answer"
  (call-with-session
   (lambda (m c)
     (define done #f)
     (client-run-waiting!
      c (lambda ()
          (define answer (minibuffer-read "Theme? " #:kind 'y-or-n))
          (set! done answer)))
     ;; It parked: client-run-waiting! returned, and the invoke loop serves the answer.
     (check-equal? done #f)
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (mock-answer! m "y")
     (check-true (eventually (lambda () (equal? done "y")))))))

; spec: input/minibuffer#R44, lisp/control-library#R78, lisp/control-library#R79
; spec: lisp/control-library#R80
(test-case "read-passwd's, read-file-name's and read-char's kinds and fields go on the wire"
  (call-with-session
   (lambda (m c)
     (define answers '())
     (define-test-command! "ask"
       (lambda ()
         (set! answers
               (list (minibuffer-read "Password: " #:kind 'secret)
                     (minibuffer-read "File: " #:kind 'file #:dir "/tmp" #:default "/tmp/x"
                                      #:require-match? #t)
                     (minibuffer-read "Key: " #:kind 'char)))))
     (define id (mock-invoke! m "ask"))
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (check-match (cdr (car (mock-reads m)))
                  `(read-from-minibuffer ,_ ... (kind secret)))
     (mock-answer! m "hunter2")
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (check-match (cdr (car (mock-reads m)))
                  `(read-from-minibuffer ,_ ... (require-match #t) (kind file) (dir "/tmp")
                                         (default "/tmp/x")))
     (mock-answer! m "/tmp/y")
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (mock-answer! m "k")
     (check-equal? (mock-wait-done m) (list id 'ok))
     (check-equal? answers '("hunter2" "/tmp/y" "k")))))

; spec: input/minibuffer#R42, lisp/control-library#R75
(test-case "candidates, a match required and y-or-n go on the wire as given"
  (call-with-session
   (lambda (m c)
     (define answer #f)
     (define-test-command! "pick"
       (lambda ()
         (set! answer (minibuffer-read "Pick: " #:candidates '("a" ("b" "the second"))
                                       #:require-match? #t #:category "command"
                                       #:kind 'y-or-n))))
     (define id (mock-invoke! m "pick"))
     (check-true (eventually (lambda () (pair? (mock-reads m)))))
     (check-match (cdr (car (mock-reads m)))
                  `(read-from-minibuffer (id ,_) (invoke ,_) (prompt "Pick: ") (initial "")
                                         (candidates ("a" ("b" "the second")))
                                         (require-match #t) (category "command")
                                         (kind y-or-n)))
     (mock-answer! m "b")
     (check-equal? (mock-wait-done m) (list id 'ok))
     (check-equal? answer "b"))))
