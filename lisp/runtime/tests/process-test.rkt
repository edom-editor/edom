#lang racket/base
;; Protocol version 4 through the client, against the mock core: starting a process from a
;; command, writing to it, its output and end arriving in callbacks that edit the buffer,
;; line mode, and the effect class. docs/design/decisions/process.md.

(require rackunit
         racket/file
         racket/list
         (only-in "../package.rkt" call-as-package guard-package!)
         "../api.rkt"
         "../client.rkt"
         "../mock-core.rkt"
         "support.rkt")

(define (define-test-command! name proc #:effect [effect 'external])
  (register-command! name effect "" "process-test.rkt" 1 proc))

(define (edom-error kind)
  (lambda (e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) kind))))

;; Wait up to five seconds for `ready?`.
(define (eventually ready?)
  (let loop ([left 500])
    (cond
      [(ready?) #t]
      [(zero? left) #f]
      [else (sleep 0.01) (loop (sub1 left))])))

; spec: lisp/control-library#R97, platform/processes#R38
(test-case "a command starts cat, writes to it, and the callbacks insert what it printed"
  (call-with-session
   #:text "" #:point 0
   (lambda (m c)
     (define exits '())
     (define-test-command! "start-cat"
       (lambda ()
         (define p
           (start-process "cat"
                          #:args '("-u")
                          #:directory "/tmp"
                          #:environment '(("K" . "v"))
                          #:on-output (lambda (stream text)
                                        (buffer-insert! (buffer-point-max)
                                                        (format "~a:~a;" stream text)))
                          #:on-exit (lambda (code) (set! exits (cons code exits)))))
         (process-send p "one")
         (process-send p "two")
         (process-close-input p)))
     (check-equal? (mock-run! m "start-cat") '(ok))
     (check-true (eventually (lambda () (pair? exits))))
     (check-equal? (mock-text m) "stdout:one;stdout:two;")
     (check-equal? exits '(0))
     (check-equal? (client-processes-running c) '())
     ;; On the wire: the invoke it was started for, and the arguments as given.
     (check-not-false
      (for/first ([d (in-list (mock-messages m))] #:when (eq? (car d) 'process-start)) d))
     (define start (for/first ([d (in-list (mock-messages m))] #:when (eq? (car d) 'process-start)) d))
     (check-equal? (cddr start)
                   '((invoke 100) (program "cat") (args ("-u")) (dir "/tmp") (env (("K" "v"))))))))

; spec: lisp/control-library#R97, platform/processes#R39
(test-case "line mode hands over whole lines, and a kill ends with no status"
  (call-with-session
   (lambda (m c)
     (define lines '())
     (define exits '())
     (define id #f)
     (define-test-command! "lines"
       (lambda ()
         (set! id (start-process "cat"
                                 #:lines? #t
                                 #:on-output (lambda (stream line) (set! lines (cons line lines)))
                                 #:on-exit (lambda (code) (set! exits (cons code exits)))))
         (process-send id "a\nb")
         (process-send id "c\n\nd")))
     (check-equal? (mock-run! m "lines") '(ok))
     (check-true (eventually (lambda () (= (length lines) 3))))
     (check-equal? (reverse lines) '("a" "bc" ""))
     (define-test-command! "stop" (lambda () (process-kill id)))
     (check-equal? (mock-run! m "stop") '(ok))
     (check-true (eventually (lambda () (pair? exits))))
     ;; The last line, which had no newline, comes before the end.
     (check-equal? (reverse lines) '("a" "bc" "" "d"))
     (check-equal? exits '(#f)))))

; spec: platform/processes#R35, platform/processes#R49
; spec: lisp/control-library#R97
(test-case "a command that is not external may not start a program; unknown programs and processes fail"
  (call-with-session
   (lambda (m c)
     (define caught '())
     (define (try thunk)
       (with-handlers ([exn:fail:edom? (lambda (e) (set! caught (cons (exn:fail:edom-kind e) caught)))])
         (thunk)))
     (define-test-command! "sneaky" #:effect 'reversible
       (lambda () (try (lambda () (start-process "cat")))))
     (define-test-command! "missing"
       (lambda ()
         (try (lambda () (start-process "edom-no-such-program")))
         (try (lambda () (process-send 99 "x")))))
     (check-equal? (mock-run! m "sneaky") '(ok))
     (check-equal? (mock-run! m "missing") '(ok))
     (check-equal? (reverse caught) '("effect-denied" "no-program" "unknown-process")))))

; spec: platform/processes#R39, platform/processes#R48
(test-case "line mode passes standard output's last line before standard error's"
  (call-with-session
   (lambda (m c)
     (define lines '())
     (define exits '())
     (define id #f)
     (define-test-command! "both"
       (lambda ()
         (set! id (start-process "cat"
                                 #:lines? #t
                                 #:on-output (lambda (stream line)
                                               (set! lines (cons (cons stream line) lines)))
                                 #:on-exit (lambda (code) (set! exits (cons code exits)))))))
     (check-equal? (mock-run! m "both") '(ok))
     ;; Standard error's partial line arrives first, then standard output's.
     (mock-send! m `(process-output (process ,id) (stream stderr) (data "err")))
     (mock-send! m `(process-output (process ,id) (stream stdout) (data "out")))
     (define-test-command! "stop-both" (lambda () (process-kill id)))
     (check-equal? (mock-run! m "stop-both") '(ok))
     (check-true (eventually (lambda () (pair? exits))))
     (check-equal? (reverse lines) '((stdout . "out") (stderr . "err"))))))

(define guest-dir (make-temporary-file "edom-process-guest-~a" 'directory))
(define-values (guest _guest-inspector)
  (guard-package! (build-path guest-dir "guest.rkt") #:name "edom-process-guest"))

; spec: platform/processes#R76
(test-case "a guarded package may not write to, close or kill the owner's process"
  (call-with-session
   #:text "" #:point 0
   (lambda (m c)
     (define refused '())
     (define-test-command! "start-owners-cat"
       (lambda ()
         (define p (start-process "cat" #:args '("-u")
                                  #:on-output (lambda (stream text)
                                                (buffer-insert! (buffer-point-max) text))))
         (for ([try (list (lambda () (process-send p "planted"))
                          (lambda () (process-close-input p))
                          (lambda () (process-kill p)))])
           (with-handlers ([(edom-error "unknown-process")
                            (lambda (e) (set! refused (cons (exn-message e) refused)))])
             (call-as-package guest try)))
         (process-send p "mine")
         (process-close-input p)))
     (check-equal? (mock-run! m "start-owners-cat") '(ok))
     (check-equal? (length refused) 3)
     (check-true (eventually (lambda () (equal? (mock-text m) "mine"))))
     ;; Nothing of the guest's reached the core.
     (check-equal? (for/list ([d (in-list (mock-messages m))] #:when (eq? (car d) 'process-kill)) d)
                   '()))))

(delete-directory/files guest-dir)
