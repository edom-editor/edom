#lang racket/base
;; Tests for client.rkt against the mock core, over in-process pipes.

(require rackunit
         racket/list
         "../api.rkt"
         "../client.rkt"
         "../mock-core.rkt"
         "../wire.rkt"
         (only-in "../package.rkt" add-package-config! call-as-package)
         "support.rkt")

(define (define-test-command! name proc #:effect [effect 'reversible])
  (register-command! name effect "" "client-test.rkt" 1 proc))

;; The round trips and requests spent by `thunk`.
(define (cost c thunk)
  (define trips (client-round-trips c))
  (define requests (client-requests c))
  (thunk)
  (values (- (client-round-trips c) trips) (- (client-requests c) requests)))

(define (edom-error kind)
  (lambda (e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) kind))))

;; ---------------------------------------------------------------------------------------------
;; Handshake

; spec: lisp/runtime#R10
(test-case "hello is sent first and welcome is awaited"
  (define-values (m c) (start-session))
  (check-equal? (mock-hello m) `(hello (protocol 29) (runtime ,default-runtime-name)))
  (check-regexp-match #rx"^racket-cs [0-9]+[.][0-9]+" default-runtime-name)
  (check-false (mock-ready? m))
  (client-send-ready! c)
  (check-true (mock-wait-ready m))
  (check-equal? (map car (reverse (mock-messages m))) '(hello ready))
  (mock-close! m))

; spec: lisp/runtime#R10
(test-case "a version mismatch fails the handshake"
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (start-mock-core core-in core-out #:protocol 2)
  (check-exn (edom-error "handshake") (lambda () (connect-client lisp-in lisp-out))))

; spec: lisp/runtime#R10
(test-case "anything but a matching welcome fails the handshake"
  (for ([answer (list '(welcome (protocol 2))
                      '(reply (id 1) (ok #t))
                      '(welcome)
                      '(greetings))])
    (define-values (core-in core-out lisp-in lisp-out) (make-connection))
    (write-frame answer core-out)
    (check-exn (edom-error "handshake") (lambda () (connect-client lisp-in lisp-out))
               (format "~s" answer)))
  ;; Garbage instead of a frame.
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (write-bytes (bytes 0 0 0 3 35 120 49) core-out)
  (check-exn (edom-error "handshake") (lambda () (connect-client lisp-in lisp-out))))

;; ---------------------------------------------------------------------------------------------
;; Registration

; spec: input/commands#R4
(test-case "registrations are forwarded with effect, doc and source"
  (call-with-session
   (lambda (m c)
     (register-command! "frob" 'external "Frobnicate.\nTwice." "lisp/init/frob.rkt" 42 void)
     (bind-key! "global" "C-c f" "frob")
     (bind-key! "global" "M-x" "not-defined-yet")
     (client-send-ready! c)
     (check-true (mock-wait-ready m))
     ;; Frames are ordered, so the mock has every registration before `ready`.
     (client-wait-for-registrations! c)
     (check-equal? (mock-commands m)
                   '(("frob" external "Frobnicate.\nTwice." "lisp/init/frob.rkt" 42)))
     (check-equal? (reverse (mock-bindings m))
                   '(("global" "C-c f" "frob") ("global" "M-x" "not-defined-yet")))
     (check-equal? (map car (reverse (mock-messages m)))
                   '(hello define-command bind-key bind-key ready))
     (check-equal? (client-registration-errors c) '())
     (check-equal? (client-requests c) 3))))

; spec: lisp/runtime#R45
(test-case "settings: defined with their value back, read, and followed when set (protocol 10)"
  (call-with-session
   (lambda (m c)
     (define seen (make-channel))
     ;; Set in the core before it is defined: the definition's answer carries it.
     (hash-set! (mock-settings m) "toy-width" 90)
     (on-setting-change! "toy-width" (lambda (v) (channel-put seen v)))
     (register-setting! "toy-width" 'int 80 "How wide." #t "toy.rkt" 3)
     (check-equal? (sync/timeout 5 seen) 90)
     (check-equal? (read-setting "toy-width") 90)
     (mock-set-setting! m "toy-width" 100)
     (check-equal? (sync/timeout 5 seen) 100)
     (check-equal? (read-setting "toy-width") 100)
     (check-exn (edom-error "bad-input") (lambda () (read-setting "nope")))
     (client-wait-for-registrations! c)
     (check-match (assq 'define-setting (mock-messages m))
                  `(define-setting (id ,_) (name "toy-width") (type int) (default 80)
                                   (doc "How wide.") (local #t) (source "toy.rkt" 3))))))

; spec: packages/model#R80, packages/model#R81
(test-case "define-hook, run-hook-with-args, provide-service and service-set reach the core (protocol 28)"
  (call-with-session
   (lambda (m c)
     (define-hook! 'toy-done-functions "Run when done." '(what))
     (define-hook! "toy-secret-functions" "" '() #:owner-only? #t)
     (provide-service 'annotate 'toy-annotate)
     (client-wait-for-registrations! c)
     (check-equal? (client-registration-errors c) '())
     (run-hook-with-args 'toy-done-functions "x" 'sym 2)
     (service-set 'mode-name 1 "Toy")
     (service-set "url-keywords" #f '(("ow" "https://owl.example/?q=%s")))
     (check-true (registry-hook? 'toy-done-functions))
     (check-false (registry-hook? 'no-such-hook))
     (define (sent tag) (filter (lambda (msg) (eq? (car msg) tag)) (reverse (mock-messages m))))
     (check-match (sent 'define-hook)
                  (list `(define-hook (id ,_) (name "toy-done-functions") (doc "Run when done.")
                                      (args ("what")))
                        `(define-hook (id ,_) (name "toy-secret-functions") (doc "") (args ())
                                      (owner-only #t))))
     (check-match (sent 'run-hook)
                  (list `(run-hook (id ,_) (invoke ()) (name "toy-done-functions")
                                   (args ("x" "sym" 2)))))
     (check-match (sent 'provide-service)
                  (list `(provide-service (id ,_) (service "annotate") (function "toy-annotate"))))
     (check-match (sent 'service-set)
                  (list `(service-set (id ,_) (invoke ()) (service "mode-name") (buffer 1)
                                      (value "Toy"))
                        `(service-set (id ,_) (invoke ()) (service "url-keywords") (buffer ())
                                      (value (("ow" "https://owl.example/?q=%s")))))))))

; spec: lisp/runtime#R19
(test-case "registration does not wait for replies, so a core that answers after ready works"
  (reset-registry!)
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (define err (open-output-string))
  (define c
    (let ([t (thread (lambda ()
                       (read-frame core-in)
                       (write-frame (quote (welcome (protocol 29))) core-out)))])
      ;; The client's reader thread, which reports rejections, inherits this error port.
      (begin0 (parameterize ([current-error-port err]) (connect-client lisp-in lisp-out))
        (thread-wait t))))
  (call-with-client-sinks
   c
   (lambda ()
     (register-command! "slow-ack" 'pure "" "f.rkt" 1 void)
     (bind-key! "global" "C-c s" "slow-ack")
     (client-send-ready! c)))
  ;; Nothing was answered, yet all three messages are already on the wire.
  (check-equal? (list (car (read-frame core-in)) (car (read-frame core-in)) (car (read-frame core-in)))
                '(define-command bind-key ready))
  (write-frame '(reply (id 1) (ok #t)) core-out)
  (write-frame '(reply (id 2) (error "bad-key" "late complaint")) core-out)
  (client-wait-for-registrations! c)
  (check-equal? (length (client-registration-errors c)) 1)
  (check-regexp-match #rx"rejected: bad-key: late complaint" (get-output-string err))
  (close-output-port core-out)
  (reset-registry!))

(test-case "what was registered before the connection existed is sent on install"
  (reset-registry!)
  (register-command! "early" 'pure "Early." "early.rkt" 3 void)
  (bind-key! "global" "C-c e" "early")
  (define-values (m c) (start-session))
  (call-with-client-sinks
   c
   (lambda ()
     (register-command! "late" 'local "" "late.rkt" 9 void)
     (client-send-ready! c)
     (check-true (mock-wait-ready m))
     (check-equal? (reverse (mock-commands m))
                   '(("early" pure "Early." "early.rkt" 3) ("late" local "" "late.rkt" 9)))
     (check-equal? (mock-bindings m) '(("global" "C-c e" "early")))))
  (mock-close! m)
  (reset-registry!))

(test-case "client-install-sinks! sets the sinks for the thread"
  (reset-registry!)
  (define-values (m c) (start-session))
  (define t
    (thread (lambda ()
              (client-install-sinks! c)
              (register-command! "installed" 'pure "" "f.rkt" 1 void)
              (bind-key! "global" "C-c i" "installed")
              (client-send-ready! c))))
  (thread-wait t)
  (check-true (mock-wait-ready m))
  (check-equal? (map car (mock-commands m)) '("installed"))
  (check-equal? (mock-bindings m) '(("global" "C-c i" "installed")))
  (mock-close! m)
  (reset-registry!))

; spec: lisp/runtime#R19
(test-case "rejected registrations are reported, not raised"
  (define err (open-output-string))
  (parameterize ([current-error-port err])
    (call-with-session
     (lambda (m c)
       (check-not-exn (lambda () (bind-key! "nowhere" "C-c x" "frob")))
       (check-not-exn (lambda () (bind-key! "global" "" "frob")))
       (bind-key! "global" "C-c y" "frob")
       (client-send-ready! c)
       (check-true (mock-wait-ready m))
       (client-wait-for-registrations! c)
       (check-equal? (mock-bindings m) '(("global" "C-c y" "frob")))
       (check-equal? (length (client-registration-errors c)) 2)
       (check-regexp-match #rx"unknown-layer" (second (client-registration-errors c)))
       (check-regexp-match #rx"bad-key" (first (client-registration-errors c))))))
  (check-regexp-match #rx"edom: bind-key \"C-c x\" in layer \"nowhere\" rejected: unknown-layer"
                      (get-output-string err)))

;; ---------------------------------------------------------------------------------------------
;; Invokes, batching, read-your-writes

(test-case "a command's edits arrive as one batch tagged with the invoke"
  (call-with-session
   #:text "hello world" #:point 5
   (lambda (m c)
     (define-test-command! "edit"
       (lambda ()
         (buffer-insert! 0 ">> ")
         (buffer-insert! (buffer-point) ",")
         (buffer-delete! 0 1)
         (buffer-set-point! 0)
         (buffer-set-point! 2)))
     (define id (mock-invoke! m "edit"))
     (define-values (trips requests) (cost c (lambda () (check-equal? (mock-wait-done m) (list id 'ok)))))
     (check-equal? (mock-text m) "> hello, world")
     (check-equal? (mock-point m) 2)
     ;; One round trip; point came from the invoke and consecutive set-points were merged.
     (check-equal? trips 1)
     (check-equal? requests 1)
     (check-equal? (mock-batches m)
                   (list (list id '((insert 0 ">> ") (insert 8 ",") (delete 0 1) (set-point 2)))))
     ;; `done` comes after the batch.
     (check-equal? (map car (take-right (reverse (mock-messages m)) 2)) '(ops done)))))

;; A batch is one package's, and names it (protocol 21, spec/security/principals.md#R57):
;; another package's code that edits in the same command sends what was queued first, and
;; its edits go in a batch of their own, as its queries name it.
; spec: security/principals#R57
(test-case "each batch and query names the package whose code made it"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define-test-command! "mixed"
       (lambda ()
         (buffer-insert! 0 "1")
         (call-as-package "other.rkt"
                          (lambda ()
                            (buffer-insert! 0 "2")
                            (buffer-substring 0 5)))
         (buffer-insert! 0 "3")))
     (check-equal? (mock-run! m "mixed") '(ok))
     (check-equal? (mock-text m) "321abc")
     (define (package-of message)
       (for/first ([field (in-list (cdr message))]
                   #:when (and (pair? field) (eq? (car field) 'package)))
         (cadr field)))
     (define sent (filter (lambda (r) (memq (car r) '(ops query))) (mock-requests m)))
     (check-equal? (map car sent) '(ops ops query ops))
     (check-equal? (map package-of sent)
                   (list #f "other.rkt" "other.rkt" #f)))))

(test-case "a command without edits sends nothing but done"
  (call-with-session
   #:text "abc" #:point 2
   (lambda (m c)
     (define seen #f)
     (define-test-command! "peek" #:effect 'pure (lambda () (set! seen (buffer-point))))
     (define-values (trips requests) (cost c (lambda () (check-equal? (mock-run! m "peek") '(ok)))))
     (check-equal? seen 2)
     (check-equal? trips 0)
     (check-equal? (mock-requests m) '()))))

(test-case "queries observe earlier edits, and share a round trip with the batch they flush"
  (call-with-session
   #:text "hello" #:point 5
   (lambda (m c)
     (define observed '())
     (define (note! v) (set! observed (cons v observed)))
     (define costs '())
     (define-test-command! "ryw"
       (lambda ()
         (buffer-insert! 5 " world")
         (buffer-insert! 0 "[")
         (define-values (trips requests)
           (cost c (lambda () (note! (buffer-substring 0 12)))))
         (set! costs (list trips requests))
         (buffer-delete! 0 1)
         (note! (buffer-char-after 0))
         (note! (buffer-point-max))
         (buffer-insert! 0 "x")
         ;; Tracked locally: no round trip, yet they reflect the queued insert.
         (define-values (trips2 requests2)
           (cost c (lambda ()
                     (note! (buffer-point-max))
                     (note! (buffer-point)))))
         (set! costs (append costs (list trips2 requests2)))
         (note! (buffer-substring 0 3))))
     (check-equal? (mock-run! m "ryw") '(ok))
     (check-equal? (reverse observed) (list "[hello world" #\h 11 12 12 "xhe"))
     ;; The first query went out with its batch: two requests, one round trip.
     (check-equal? costs '(1 2 0 0))
     (check-equal? (mock-text m) "xhello world")
     (check-equal? (mock-point m) 12)
     ;; point-max came with the invoke and was tracked from there: no query for it. The
     ;; first read brought a piece of the text (decision 0064), which the later reads and
     ;; edits kept up to date: they ask nothing, and the rest goes out at the end.
     (check-equal? (map car (mock-requests m)) '(ops query ops))
     (check-equal? (length (mock-batches m)) 2)
     (check-true (andmap (lambda (b) (equal? (car b) 100)) (mock-batches m)) "all tagged"))))

(test-case "reads inside a piece read before ask nothing, and follow the edits made"
  (call-with-session
   #:text (make-string 10000 #\a) #:point 0
   (lambda (m c)
     (define got '())
     (define-test-command! "scan"
       (lambda ()
         (define-values (trips _r)
           (cost c (lambda ()
                     (for ([i (in-range 0 2000)]) (buffer-char-after i)))))
         (buffer-insert! 10 "XY")
         (buffer-delete! 0 2)
         (set! got (list trips (buffer-substring 6 12) (buffer-char-after 8)
                         (buffer-char-after 10000) (buffer-point-max)))))
     (check-equal? (mock-run! m "scan") '(ok))
     (check-equal? got '(1 "aaXYaa" #\X #f 10000))
     (check-equal? (substring (mock-text m) 0 12) "aaaaaaaaXYaa"))))

(test-case "char-after and substring results are converted"
  (call-with-session
   #:text "aλ😀" #:point 0
   (lambda (m c)
     (define got #f)
     (define-test-command! "chars"
       (lambda ()
         (set! got (list (buffer-char-after 0) (buffer-char-after 1) (buffer-char-after 2)
                         (buffer-char-after 3) (buffer-substring 1 3) (buffer-point-max)))))
     (check-equal? (mock-run! m "chars") '(ok))
     (check-equal? got (list #\a #\λ #\😀 #f "λ😀" 3)))))

(test-case "text with quotes, control and non-BMP characters crosses the wire intact"
  (define nasty "q\"\\ \u0000\u0001\a\e\u007F\n\t\r λ 😀 \U10FFFF (ok) #t")
  (call-with-session
   (lambda (m c)
     (define back #f)
     (define-test-command! "nasty"
       (lambda ()
         (buffer-insert! 0 nasty)
         (set! back (buffer-substring 0 (string-length nasty)))))
     (check-equal? (mock-run! m "nasty") '(ok))
     (check-equal? (mock-text m) nasty)
     (check-equal? back nasty))))

(test-case "a very large edit queue is flushed in several batches of the same invoke"
  (call-with-session
   (lambda (m c)
     (define-test-command! "many"
       (lambda () (for ([i (in-range 5000)]) (buffer-insert! (buffer-point) "ab"))))
     (check-equal? (mock-run! m "many") '(ok))
     (check-equal? (string-length (mock-text m)) 10000)
     (check-equal? (mock-point m) 10000)
     (check-true (< 1 (length (mock-batches m)) 10))
     (check-equal? (remove-duplicates (map car (mock-batches m))) '(100)))))

(test-case "the invoke's arguments are available to the command"
  (call-with-session
   (lambda (m c)
     (define seen #f)
     (define-test-command! "args"
       (lambda ()
         (define inv (current-invoke))
         (set! seen (list (invoke-args inv) (invoke-prefix-arg inv) (invoke-deadline-ms inv)))))
     (check-equal? (mock-run! m "args" #:args '(1 "two" (#t)) #:prefix-arg 4) '(ok))
     (check-equal? seen '((1 "two" (#t)) 4 4))
     (check-false (current-invoke)))))

(test-case "each command runs in the invoke context of its own invoke"
  (call-with-session
   (lambda (m c)
     (define seen '())
     (define-test-command! "context"
       (lambda ()
         (set! seen (cons (list (current-prefix-arg) (prefix-numeric-value) (current-invoke-args))
                          seen))))
     (check-equal? (mock-run! m "context") '(ok))
     (check-equal? (mock-run! m "context" #:prefix-arg 3) '(ok))
     (check-equal? (mock-run! m "context" #:prefix-arg -2 #:args '(1 "two" (#t))) '(ok))
     (check-equal? (mock-run! m "context" #:prefix-arg 0) '(ok))
     ;; Nothing leaks from one invoke into the next.
     (check-equal? (mock-run! m "context") '(ok))
     (check-equal? (reverse seen)
                   '((#f 1 ())
                     (3 3 ())
                     (-2 -2 (1 "two" (#t)))
                     (0 0 ())
                     (#f 1 ())))
     ;; This thread is not running a command.
     (check-eq? (current-invoke-context) no-invoke-context))))

(test-case "the invoke context is checked by contract"
  (check-exn exn:fail:contract? (lambda () (invoke-context "3" '())))
  (check-exn exn:fail:contract? (lambda () (invoke-context 1.5 '())))
  (check-exn exn:fail:contract? (lambda () (invoke-context #f 'not-a-list)))
  (check-exn exn:fail:contract? (lambda () (current-invoke-context #f)))
  (check-exn exn:fail:contract? (lambda () (prefix-numeric-value "3"))))

;; ---------------------------------------------------------------------------------------------
;; Errors

(test-case "an error reply raises an exception carrying kind and message"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define caught #f)
     (define after #f)
     (define-test-command! "probe"
       (lambda ()
         (with-handlers ([exn:fail:edom? (lambda (e) (set! caught e))])
           (buffer-substring 2 9))
         (set! after (buffer-substring 0 3))))
     (check-equal? (mock-run! m "probe") '(ok))
     (check-equal? (exn:fail:edom-kind caught) "out-of-range")
     (check-equal? (exn-message caught) "buffer-substring 2..9 but point-max is 3")
     (check-equal? after "abc"))))

; spec: lisp/runtime#R64
(test-case "an uncaught error reply becomes done (error kind message)"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define-test-command! "oops" (lambda () (buffer-char-after 99)))
     (check-equal? (mock-run! m "oops")
                   '(error "out-of-range" "char-after 99 but point-max is 3")))))

; spec: lisp/runtime#R64
(test-case "a rejected batch applies nothing and surfaces at the flush"
  (call-with-session
   #:text "abc" #:point 3
   (lambda (m c)
     (define caught #f)
     (define observed #f)
     (define-test-command! "bad-batch"
       (lambda ()
         (buffer-insert! 0 "x")       ; valid on its own
         (buffer-delete! 10 20)       ; invalid: the whole batch is rejected
         (with-handlers ([exn:fail:edom? (lambda (e) (set! caught (exn:fail:edom-kind e)))])
           (buffer-char-after 0))
         ;; The local tracking was discarded: these now ask the core.
         (set! observed (list (buffer-point) (buffer-point-max)))))
     (check-equal? (mock-run! m "bad-batch") '(ok))
     (check-equal? caught "out-of-range")
     (check-equal? observed '(3 3))
     (check-equal? (mock-text m) "abc")
     (check-equal? (mock-batches m) '())))
  ;; The same failure at the end of the command fails the invoke.
  (call-with-session
   #:text "abc" #:point 3
   (lambda (m c)
     (define-test-command! "bad-end" (lambda () (buffer-insert! 0 "x") (buffer-delete! 10 20)))
     (check-equal? (mock-run! m "bad-end") '(error "out-of-range" "delete 10..20 but point-max is 4"))
     (check-equal? (mock-text m) "abc"))))

; spec: lisp/runtime#R64
(test-case "a command that raises: done (error ...), queued edits dropped, flushed ones kept"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define-test-command! "boom"
       (lambda ()
         (buffer-insert! 0 "1")
         (buffer-char-after 0)        ; flushes the first insert
         (buffer-insert! 0 "2")       ; still queued when the error happens
         (error "boom: something broke")))
     (define-test-command! "raise-value" (lambda () (buffer-insert! 0 "z") (raise 'not-an-exn)))
     (define-test-command! "kinded"
       (lambda () (raise (exn:fail:edom "custom failure" (current-continuation-marks) "my-kind"))))
     (define-test-command! "fine" (lambda () (buffer-insert! 0 "ok ")))
     (check-equal? (mock-run! m "boom") '(error "lisp-error" "boom: something broke"))
     (check-equal? (mock-text m) "1abc")
     (check-equal? (length (mock-batches m)) 1)
     (check-equal? (mock-run! m "raise-value") '(error "lisp-error" "raised 'not-an-exn"))
     (check-equal? (mock-text m) "1abc")
     (check-equal? (mock-run! m "kinded") '(error "my-kind" "custom failure"))
     ;; The loop survives and the dropped edits do not leak into the next command.
     (check-equal? (mock-run! m "fine") '(ok))
     (check-equal? (mock-text m) "ok 1abc"))))

; spec: lisp/runtime#R49, lisp/runtime#R64
(test-case "an unknown command and a malformed invoke are answered with done (error ...)"
  (call-with-session
   (lambda (m c)
     (check-match (mock-run! m "no-such-command") (list 'error "unknown-command" _))
     (mock-send! m '(invoke (id 77) (command not-a-string) (args ()) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1)
                            (prefix-arg ()) (deadline-ms 4)))
     (check-match (mock-wait-done m) (list 77 'error "bad-message" _)))))

; spec: lisp/runtime#R49
(test-case "a malformed reply fails the request it answers instead of hanging it"
  (reset-registry!)
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (define c
    (let ([t (thread (lambda ()
                       (read-frame core-in)
                       (write-frame (quote (welcome (protocol 29))) core-out)))])
      (begin0 (connect-client lisp-in lisp-out)
        (thread-wait t))))
  (define answers (list '(reply (id 1) (ok 1 2)) '(reply (id 2) (okay 3)) '(reply (id 3) (ok 7))))
  (thread (lambda ()
            (for ([answer answers])
              (read-frame core-in)
              (write-frame answer core-out))))
  (check-exn (edom-error "bad-message") (lambda () (client-query c 1 '(point))))
  (check-exn (edom-error "bad-message") (lambda () (client-query c 1 '(point))))
  (check-equal? (client-query c 1 '(point)) 7)
  (close-output-port core-out))

;; ---------------------------------------------------------------------------------------------
;; Ordering

; spec: lisp/runtime#R60
(test-case "invokes that arrive while a command runs are queued and run in order"
  (call-with-session
   (lambda (m c)
     (define gate (make-semaphore 0))
     (define started (make-semaphore 0))
     (define running 0)
     (define overlap? #f)
     (define (body tag)
       (lambda ()
         (set! running (add1 running))
         (when (> running 1) (set! overlap? #t))
         (semaphore-post started)
         (when (equal? tag "a") (semaphore-wait gate))
         (buffer-insert! (buffer-point) tag)
         (sleep 0.01)
         (set! running (sub1 running))))
     (for ([tag '("a" "b" "c")]) (define-test-command! tag (body tag)))
     (define ids (for/list ([tag '("a" "b" "c" "a")]) (mock-invoke! m tag)))
     (semaphore-wait started)
     ;; "a" is blocked; nothing else has started or finished.
     (check-false (sync/timeout 0.1 started))
     (check-false (mock-wait-done m 0.05))
     (semaphore-post gate)
     (semaphore-post gate)
     (check-equal? (for/list ([id ids]) (mock-wait-done m)) (for/list ([id ids]) (list id 'ok)))
     (check-false overlap?)
     ;; The invokes that waited do not trust the point they were sent with (0, from before
     ;; "a" ran): they ask, so each inserts where the one before left point.
     (check-equal? (mock-text m) "abca")
     (check-equal? (map car (reverse (mock-batches m))) ids))))

; spec: lisp/runtime#R43
(test-case "hooks reach their handlers in order; unknown hooks and tags are ignored"
  (define err (open-output-string))
  ;; The invoke loop's thread, which runs the handlers, inherits this error port.
  (parameterize ([current-error-port err])
    (call-with-session
     (lambda (m c)
       (define seen '())
       (client-add-hook-handler!
        c (hook-entry 1 "after-change-functions" (lambda (h) (set! seen (cons h seen))) #f #f #f))
       (client-add-hook-handler!
        c (hook-entry 2 "after-change-functions" (lambda (h) (error "handler failure")) #f #f #f))
       (define-test-command! "mark" (lambda () (set! seen (cons 'command seen))))
       (mock-send! m '(hook (event "after-change")
                            (txn (buffer 1) (rev 42) (source "user") (kind edit) (changes 1) (tree))))
       (mock-send! m '(hook (event "nobody-listens")
                            (txn (buffer 1) (rev 43) (source "lisp") (kind edit) (changes 2) (tree))))
       (mock-send! m '(from-the-future (id 3) (payload "x")))
       (mock-send! m '(hook (event "after-change")))
       (mock-send! m '(reply (id 424242) (ok #t)))
       (check-equal? (mock-run! m "mark") '(ok))
       (mock-send! m '(hook (event "after-change")
                            (txn (buffer ()) (rev 44) (source "native") (kind undo) (changes 3)
                                 (tree (inserted 9 4) (attr 9 "class")))))
       (check-equal? (mock-run! m "mark") '(ok))
       (check-equal? (reverse seen)
                     (list (hook "after-change" 1 42 "user" 1 'edit '() #f)
                           'command
                           (hook "after-change" #f 44 "native" 3 'undo
                                 '((inserted 9 4) (attr 9 "class")) #f)
                           'command))
       ;; Each handler asked the core for the event, by its id (protocol 11).
       (check-equal? (mock-subscriptions m)
                     '(("after-change-functions" 2) ("after-change-functions" 1)))
       ;; The failure is said in *Messages* and the echo area, as Emacs says it.
       (check-not-false
        (for/or ([d (in-list (mock-messages m))])
          (and (eq? (car d) 'message)
               (regexp-match? #rx"^Error in after-change \\(.*\\): handler failure"
                              (cadr (assq 'text (cdr d)))))))))))

;; ---------------------------------------------------------------------------------------------
;; GC monitor and concurrent writers

(define (wait-until ok? [timeout 10])
  (define deadline (+ (current-inexact-milliseconds) (* 1000 timeout)))
  (let loop ()
    (cond [(ok?) #t]
          [(> (current-inexact-milliseconds) deadline) #f]
          [else (sleep 0.01) (loop)])))

; spec: packages-system/packages#R114, packages-system/packages#R30
(test-case "a #:config that fails for a sandboxed package is said, and it is not counted loaded"
  (parameterize ([current-error-port (open-output-string)])
    (call-with-session
     (lambda (m c)
       (add-package-config! "cfgfail" (lambda () (error 'cfgfail-setup "unbound here")))
       (mock-send! m '(run-config (name "cfgfail")))
       (define (said)
         (for/or ([d (in-list (mock-messages m))])
           (and (eq? (car d) 'package-loaded) d)))
       (check-true (wait-until said))
       (define error-field (assq 'error (cdr (said))))
       (check-not-false error-field (format "~s" (said)))
       (check-equal? (cadr error-field) "config-failed")
       (check-regexp-match #rx"#:config failed: .*unbound here.*runs in the sandbox"
                           (caddr error-field))))))

; spec: lisp/runtime#R57
(test-case "gc-pause is sent for each collection"
  (call-with-session
   (lambda (m c)
     (client-start-gc-monitor! c)
     (collect-garbage 'major)
     (check-true (wait-until (lambda () (ormap second (mock-gc-pauses m)))) "a major collection")
     (collect-garbage 'minor)
     (check-true (wait-until (lambda () (ormap (lambda (p) (not (second p))) (mock-gc-pauses m))))
                 "a minor collection")
     (for ([p (mock-gc-pauses m)])
       (check-pred exact-nonnegative-integer? (first p))
       (check-pred boolean? (second p))
       ;; A pause is measured in microseconds: more than zero, far less than a minute.
       (check-true (< (first p) 60000000)))
     (check-true (ormap (lambda (p) (positive? (first p))) (mock-gc-pauses m))))))

; spec: lisp/runtime#R57, lisp/runtime#R59
(test-case "frames from the GC monitor and from commands do not interleave"
  (call-with-session
   #:text (make-string 2000 #\x) #:point 0
   (lambda (m c)
     (client-start-gc-monitor! c)
     (define failures 0)
     (define workers
       (for/list ([w (in-range 4)])
         (thread
          (lambda ()
            (for ([i (in-range 200)])
              (define n (+ 1 (random 1500)))
              (unless (equal? (client-query c 1 `(buffer-substring 0 ,n)) (make-string n #\x))
                (set! failures (add1 failures))))))))
     (define collector
       (thread (lambda () (for ([i (in-range 100)]) (collect-garbage 'minor) (sleep 0)))))
     (for-each thread-wait (cons collector workers))
     (check-equal? failures 0)
     ;; Had two frames interleaved, the mock would have failed to parse and closed.
     (check-false (client-closed? c))
     (check-equal? (client-query c 1 '(point-max)) 2000)
     (check-true (wait-until (lambda () (>= (length (mock-gc-pauses m)) 50))))
     (check-equal? (count (lambda (d) (eq? (car d) 'query)) (mock-messages m)) 801))))

(test-case "requests outside an invoke: client-query and client-apply-ops"
  (call-with-session
   #:text "abc" #:point 1
   (lambda (m c)
     (check-equal? (client-query c 1 '(point)) 1)
     (check-equal? (client-apply-ops c 1 #f (list (op-insert 3 "d"))) 1)
     (check-equal? (mock-batches m) '((() ((insert 3 "d")))))
     (check-exn (edom-error "unknown-buffer") (lambda () (client-query c 9 '(point))))
     (check-exn (edom-error "out-of-range")
                (lambda () (client-apply-ops c 1 #f (list (op-set-point 99))))))))

;; ---------------------------------------------------------------------------------------------
;; Shutdown

; spec: lisp/runtime#R49
(test-case "the invoke loop returns when the core closes the socket"
  (reset-registry!)
  (define-values (m c) (start-session))
  (define loop (thread (lambda () (client-run c))))
  (client-start-gc-monitor! c)
  (check-false (sync/timeout 0.05 loop))
  (mock-close! m)
  (check-not-false (sync/timeout 5 loop))
  (check-true (client-closed? c))
  (check-false (client-close-reason c))
  (check-exn (edom-error "connection-closed") (lambda () (client-query c 1 '(point))))
  (check-exn (edom-error "connection-closed") (lambda () (client-send-ready! c)))
  ;; Registering after the close is harmless.
  (call-with-client-sinks c (lambda () (check-not-exn (lambda () (bind-key! "global" "a" "b")))))
  (reset-registry!))

; spec: lisp/runtime#R49
(test-case "a command blocked on a reply is released when the socket closes"
  (reset-registry!)
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  ;; A core that welcomes, invokes, and then never answers the query.
  (define c
    (let ()
      (define t (thread (lambda ()
                          (read-frame core-in)
                          (write-frame (quote (welcome (protocol 29))) core-out))))
      (begin0 (connect-client lisp-in lisp-out)
        (thread-wait t))))
  (define result #f)
  (define-test-command! "stuck"
    (lambda ()
      (set! result (with-handlers ([exn:fail:edom? exn:fail:edom-kind]) (buffer-char-after 0)))))
  (define loop (thread (lambda () (client-run c))))
  (write-frame '(invoke (id 1) (command "stuck") (args ()) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ())
                        (deadline-ms 4))
               core-out)
  (check-equal? (car (read-frame core-in)) 'query)
  (close-output-port core-out)
  (check-not-false (sync/timeout 5 loop))
  (check-equal? result "connection-closed")
  (reset-registry!))

; spec: lisp/runtime#R49
(test-case "a broken frame ends the session with a reason"
  (for ([garbage (list (bytes 255 255 255 255)
                       (bytes 0 0 0 2 #xff #xfe)
                       (bytes 0 0 0 5 35 108 97 110 103)
                       (bytes 0 0 0 9 40 114))])
    (define-values (m c) (start-session))
    (define loop (thread (lambda () (client-run c))))
    (mock-send-bytes! m garbage)
    (mock-close! m)
    (check-not-false (sync/timeout 5 loop))
    (check-pred string? (client-close-reason c) (format "~s" garbage))))

;; ---------------------------------------------------------------------------------------------
;; The event queue

(require/expose runtime/client (make-queue queue-put! queue-get!))

; spec: lisp/runtime#R98
(test-case "the event queue takes and gives each event in a time its length does not grow"
  (define q (make-queue))
  (define n 200000)
  (define start (current-inexact-milliseconds))
  (for ([i (in-range n)]) (queue-put! q i))
  (check-equal? (for/list ([_ (in-range 3)]) (queue-get! q)) '(0 1 2))
  (for ([i (in-range 3 n)]) (check-eqv? (queue-get! q) i))
  ;; An append per event made 200,000 events cost minutes; a constant cost, a moment.
  (check-true (< (- (current-inexact-milliseconds) start) 5000)))
