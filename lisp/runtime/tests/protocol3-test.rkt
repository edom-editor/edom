#lang racket/base
;; Protocol version 3 through the client, against the mock core: `run-command` (native and
;; Lisp commands, effect classes, nesting, cancelling), `create-buffer` and the buffer
;; helpers built on `run-command`, and the `elements` query. docs/design/decisions/protocol-3.md.

(require rackunit
         racket/list
         racket/match
         "../api.rkt"
         "../client.rkt"
         "../mock-core.rkt"
         "../wire.rkt"
         "support.rkt")

(define (define-test-command! name proc #:effect [effect 'reversible])
  (register-command! name effect "" "protocol3-test.rkt" 1 proc))

(define (edom-error kind)
  (lambda (e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) kind))))

;; The round trips spent by `thunk`.
(define (round-trips c thunk)
  (define before (client-round-trips c))
  (thunk)
  (- (client-round-trips c) before))

;; The messages with tag `tag` the mock has received, oldest first.
(define (received m tag)
  (filter (lambda (d) (eq? (car d) tag)) (reverse (mock-messages m))))

;; ---------------------------------------------------------------------------------------------
;; Native commands

; spec: input/commands#R66, lisp/control-library#R60
(test-case "run-command flushes queued edits first, runs the command, and the next batch is based on its revision"
  (call-with-session
   #:text "ab" #:point 2
   (lambda (m c)
     (define results '())
     (define trips #f)
     (define-test-command! "typist"
       (lambda ()
         (set! trips
               (round-trips
                c
                (lambda ()
                  (buffer-insert! 2 "c")
                  (set! results (cons (run-command "newline" #:prefix-arg 2) results))
                  ;; The command moved point; the reply says where to.
                  (buffer-insert! (buffer-point) "d")
                  (set! results (cons (run-command "forward-char" "an argument" 7) results)))))))
     (check-equal? (mock-run! m "typist") '(ok))
     (check-equal? (mock-text m) "abc\n\nd")
     ;; Each answers its command's value (protocol 26): the stand-ins return nil.
     (check-equal? results '(() ()))
     ;; flush, run-command, flush, run-command: the replies say where point is.
     (check-equal? trips 4)
     ;; What the mock ran: name, args, prefix argument, buffer.
     (check-equal? (reverse (mock-ran m))
                   '(("newline" () 2 1) ("forward-char" ("an argument" 7) () 1)))
     ;; On the wire: the invoke, the command's buffer by default, `()` for no prefix.
     (check-match (received m 'run-command)
                  (list `(run-command (id ,_) (invoke 100) (buffer 1) (command "newline") (args ())
                                      (prefix-arg 2) (positions #t))
                        `(run-command (id ,_) (invoke 100) (buffer 1) (command "forward-char")
                                      (args ("an argument" 7)) (prefix-arg ()) (positions #t))))
     ;; The batch before the command named the invoke's revision; the batch after it names
     ;; the revision the command left, which the reply carried: the base check still holds.
     (check-match (received m 'ops)
                  (list `(ops (id ,_) (invoke 100) (buffer 1) (base 0) (list (insert 2 "c")))
                        `(ops (id ,_) (invoke 100) (buffer 1) (base 2) (list (insert 5 "d"))))))))

(test-case "from a core that does not answer positions, point is asked for again after a command"
  (call-with-session
   #:text "ab" #:point 2
   (lambda (m c)
     (mock-without-positions! m)
     (define trips #f)
     (define-test-command! "typist"
       (lambda ()
         (set! trips
               (round-trips
                c
                (lambda ()
                  (buffer-insert! 2 "c")
                  (run-command "newline" #:prefix-arg 2)
                  (buffer-insert! (buffer-point) "d")
                  (run-command "forward-char" "an argument" 7))))))
     (check-equal? (mock-run! m "typist") '(ok))
     (check-equal? (mock-text m) "abc\n\nd")
     ;; flush, run-command, point, flush, run-command.
     (check-equal? trips 5))))

(test-case "after a command that changed nothing, the text read before is still known"
  (call-with-session
   #:text "hello world" #:point 0
   (lambda (m c)
     (mock-define-native! m "nothing" 'pure (lambda (m args prefix) #t))
     (define seen '())
     (define trips #f)
     (define-test-command! "reader" #:effect 'pure
       (lambda ()
         (set! trips
               (round-trips
                c
                (lambda ()
                  (set! seen (cons (buffer-substring 0 5) seen))
                  (run-command "nothing")
                  ;; Point, point-max and the text: none is asked for again.
                  (set! seen (cons (list (buffer-point) (buffer-point-max) (buffer-substring 6 11))
                                   seen)))))))
     (check-equal? (mock-run! m "reader") '(ok))
     (check-equal? (reverse seen) '("hello" (0 11 "world")))
     ;; The text (the invoke said where the end is), then the command.
     (check-equal? trips 2))))

; spec: lisp/control-library#R60
(test-case "a refused or failing command raises its error kind, which a command may catch"
  (call-with-session
   #:text "ab" #:point 0
   (lambda (m c)
     (mock-define-native! m "fail" 'local (lambda (m args prefix) (cons "bad-input" "no good")))
     (define caught '())
     (define (try thunk)
       (with-handlers ([exn:fail:edom? (lambda (e)
                                         (set! caught (cons (exn:fail:edom-kind e) caught)))])
         (thunk)))
     (define-test-command! "mover" #:effect 'local
       (lambda ()
         (try (lambda () (run-command "newline")))       ; reversible: stronger than local
         (try (lambda () (run-command "save-buffer")))   ; external
         (try (lambda () (run-command "no-such-command")))
         (try (lambda () (run-command "fail")))
         (try (lambda () (run-command "forward-char" #:buffer 77)))
         (run-command "forward-char")))
     (define-test-command! "looker" #:effect 'pure
       (lambda () (run-command "forward-char")))
     (check-equal? (mock-run! m "mover") '(ok))
     (check-equal? (reverse caught)
                   '("effect-denied" "effect-denied" "unknown-command" "bad-input" "not-current"))
     (check-equal? (mock-text m) "ab")
     (check-equal? (mock-point m) 1)
     ;; Uncaught, it is the command's own failure.
     (check-match (mock-run! m "looker")
                  (list 'error "effect-denied" (regexp #rx"looker is declared pure")))
     (check-equal? (mock-point m) 1))))

; spec: lisp/control-library#R60
(test-case "a command that prompts returns at once, its prompt open, with the command's value"
  (call-with-session
   (lambda (m c)
     (define seen #f)
     (define-test-command! "asker" #:effect 'local
       (lambda () (set! seen (run-command "switch-to-buffer"))))
     (check-equal? (mock-run! m "asker") '(ok))
     (check-equal? seen '())
     (check-true (mock-prompt? m)))))

(test-case "without a core, and outside a command, run-command raises"
  (check-exn #rx"no connection to the core" (lambda () (run-command "newline")))
  (check-exn #rx"no connection to the core" (lambda () (create-buffer "x")))
  (call-with-session
   (lambda (m c)
     ;; A backend that belongs to no invoke: there is no command whose class would count.
     (define-values (_backend _flush! _discard! _tree core) (make-protocol-backend c 1 #f))
     (parameterize ([current-core-backend core])
       (check-exn (edom-error "not-running") (lambda () (run-command "newline")))))))

;; A command's buffer reads name its invoke, so the core answers them for the command's
;; principal, never the owner (spec/security/principals.md#R54, D23).
; spec: security/principals#R54
(test-case "the buffer backend's queries name the invoke that reads"
  (call-with-session
   #:text "hello" #:point 2
   (lambda (m c)
     (define-test-command! "reader"
       (lambda ()
         (buffer-substring 1 3)
         (buffer-point-max)))
     (check-equal? (mock-run! m "reader") '(ok))
     (define queries (received m 'query))
     (check-false (null? queries))
     (for ([q (in-list queries)])
       (check-equal? (assq 'invoke (cdr q)) '(invoke 100) (format "~s" q))))))

;; ---------------------------------------------------------------------------------------------
;; Lisp commands run from Lisp commands

; spec: lisp/runtime#R38
(test-case "a Lisp command runs a Lisp command through the core: nested, in order, each in its own context"
  (call-with-session
   #:text "ab" #:point 2
   (lambda (m c)
     (define trace '())
     (define (note! . what) (set! trace (cons what trace)))
     (define-test-command! "inner"
       (lambda ()
         (note! 'inner (current-invoke-args) (current-prefix-arg)
                (invoke-request (current-invoke)) (buffer-point) (buffer-point-max))
         (buffer-insert! (buffer-point) "<i>")
         "inner's"))
     (define-test-command! "outer"
       (lambda ()
         (buffer-insert! 2 "1")
         (note! 'before (current-invoke-args) (invoke-request (current-invoke)))
         (note! 'returned (run-command "inner" "x" 3 #:prefix-arg 5))
         ;; The outer command's context is its own again, and it sees the inner's edit.
         (note! 'after (current-invoke-args) (current-prefix-arg) (buffer-point))
         (buffer-insert! (buffer-point) "2")))
     (check-equal? (mock-run! m "outer" #:args '("o")) '(ok))
     (check-equal? (mock-text m) "ab1<i>2")
     (check-match (reverse trace)
                  (list '(before ("o") #f)
                        ;; The inner invoke names the request it serves, and carries the
                        ;; buffer as the outer command's flushed edit left it.
                        (list 'inner '("x" 3) 5 (? exact-nonnegative-integer?) 3 3)
                        ;; The inner command's value (protocol 26, decision 0184).
                        '(returned "inner's")
                        '(after ("o") #f 6)))
     ;; The inner command's batch carries its own invoke id (the core files it under the
     ;; outer command's undo step); only the outer invoke's `done` ends a key's command.
     (check-equal? (map car (reverse (mock-batches m))) '(100 101 100))
     ;; The inner `done` carries its command's value (protocol 26).
     (check-match (received m 'done) (list '(done (id 101) (ok "inner's")) '(done (id 100) (ok))))
     ;; The same command still runs from a key.
     (check-equal? (mock-run! m "inner") '(ok)))))

; spec: input/commands#R63
(test-case "commands nest several deep, and an inner failure is the outer command's to handle"
  (call-with-session
   (lambda (m c)
     (define order '())
     (define-test-command! "deeper"
       (lambda ()
         (define n (car (current-invoke-args)))
         (set! order (cons n order))
         (when (< n 4) (run-command "deeper" (add1 n)))
         (set! order (cons (- n) order))))
     (check-equal? (mock-run! m "deeper" #:args '(1)) '(ok))
     (check-equal? (reverse order) '(1 2 3 4 -4 -3 -2 -1))

     (define-test-command! "breaks" (lambda () (buffer-insert! 0 "dropped") (error "inner trouble")))
     (define caught #f)
     (define-test-command! "careful"
       (lambda ()
         (with-handlers ([exn:fail:edom? (lambda (e)
                                           (set! caught (list (exn:fail:edom-kind e) (exn-message e))))])
           (run-command "breaks"))
         (buffer-insert! 0 "kept")))
     (define-test-command! "careless" (lambda () (run-command "breaks")))
     (check-equal? (mock-run! m "careful") '(ok))
     (check-equal? caught '("lisp-error" "inner trouble"))
     (check-equal? (mock-text m) "kept")
     (check-equal? (mock-run! m "careless") '(error "lisp-error" "inner trouble")))))

; spec: input/commands#R49, input/commands#R51, input/commands#R52, lisp/runtime#R36
(test-case "cancelling the command a key ran stops the command it is running, inside out"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define started (make-semaphore 0))
     (define-test-command! "spin"
       (lambda ()
         (buffer-insert! 0 "queued and dropped")
         (semaphore-post started)
         (let loop () (sleep 0.001) (loop))))
     (define after-inner #f)
     (define-test-command! "outer"
       (lambda ()
         (run-command "spin")
         (set! after-inner #t)))
     (define-test-command! "fine" (lambda () (buffer-insert! 0 "ok")))
     (define outer (mock-invoke! m "outer"))
     (semaphore-wait started)
     ;; The core knows the outer invoke only, and cancels that.
     (mock-cancel! m outer)
     (check-match (mock-wait-done m) (list (== outer) 'error "cancelled" _))
     (check-false after-inner)
     ;; The inner invoke answered first, then the outer.
     (check-match (received m 'done)
                  (list `(done (id ,(== (add1 outer))) (error "cancelled" ,_))
                        `(done (id ,(== outer)) (error "cancelled" ,_))))
     (check-equal? (mock-text m) "abc")
     ;; The runtime is as usable as before, and a nested command can run again.
     (check-equal? (mock-run! m "fine") '(ok))
     (define-test-command! "again" (lambda () (run-command "fine")))
     (check-equal? (mock-run! m "again") '(ok))
     (check-equal? (mock-text m) "okokabc"))))

; spec: input/commands#R60, input/commands#R64, lisp/runtime#R38
(test-case "an invoke for a run-command nobody waits on any more is answered, not run"
  (reset-registry!)
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (define c
    (let ()
      (define t (thread (lambda ()
                          (read-frame core-in)
                          (write-frame (quote (welcome (protocol 29))) core-out))))
      (begin0 (connect-client lisp-in lisp-out)
        (thread-wait t))))
  (define ran '())
  (define-test-command! "inner" (lambda () (set! ran (cons 'inner ran))))
  (define-test-command! "outer" (lambda () (run-command "inner")))
  (define loop (thread (lambda () (client-run c))))
  (define (invoke id command . more)
    `(invoke (id ,id) (command ,command) (args ()) (buffer 1) (point 0) (point-max 0) (rev 0)
             (focus 1) (prefix-arg ()) (deadline-ms 4) ,@more))
  (write-frame (invoke 1 "outer") core-out)
  (define request (read-frame core-in))
  (check-match request `(run-command (id ,_) (invoke 1) (buffer 1) (command "inner") (args ())
                                     (prefix-arg ()) (positions #t)))
  (define request-id (cadr (assq 'id (cdr request))))
  ;; The outer command is cancelled while it waits; the invoke for its request comes late.
  (write-frame '(cancel (id 1)) core-out)
  (check-match (read-frame core-in) (list 'done '(id 1) (list 'error "cancelled" _)))
  (write-frame (invoke 2 "inner" `(request ,request-id)) core-out)
  (check-match (read-frame core-in) (list 'done '(id 2) (list 'error "cancelled" _)))
  (check-equal? ran '())
  ;; An invoke that names a request this runtime never sent is answered the same way.
  (write-frame (invoke 3 "inner" '(request 9999)) core-out)
  (check-match (read-frame core-in) (list 'done '(id 3) (list 'error "cancelled" _)))
  ;; A plain invoke is still run.
  (write-frame (invoke 4 "inner") core-out)
  (check-equal? (read-frame core-in) '(done (id 4) (ok)))
  (check-equal? ran '(inner))
  (close-output-port core-out)
  (check-not-false (sync/timeout 5 loop))
  (reset-registry!))

;; ---------------------------------------------------------------------------------------------
;; Buffers

; spec: lisp/control-library#R12
(test-case "a command makes, lists, shows and kills buffers"
  (call-with-session
   #:text "ab" #:point 0
   (lambda (m c)
     (define seen '())
     (define (note! v) (set! seen (cons v seen)))
     (define-test-command! "buffers" #:effect 'local
       (lambda ()
         (note! (command-buffer))
         (define first (create-buffer "*outline*" "Guide\n"))
         (note! (command-buffer))                     ; not shown: commands still run here
         (define second (create-buffer "*outline*" #:show? #t))
         (note! (eqv? (command-buffer) second))
         (note! (map cdr (buffer-list)))
         (note! (buffer-name second))
         (note! (buffer-name 4242))
         ;; Commands now run where the user is: in the buffer that was shown.
         (run-command "forward-char")
         (switch-to-buffer "*outline*")
         (note! (eqv? (command-buffer) first))
         (kill-buffer second)
         (note! (map cdr (buffer-list)))
         (switch-to-buffer 1)
         (note! (command-buffer))))
     (check-equal? (mock-run! m "buffers") '(ok))
     (check-equal? (reverse seen)
                   '(1 1 #t ("*scratch*" "*outline*" "*outline*<2>") "*outline*<2>" #f
                       #t ("*scratch*" "*outline*") 1))
     (check-match (received m 'create-buffer)
                  (list `(create-buffer (id ,_) (invoke 100) (name "*outline*") (text "Guide\n")
                                        (show #f))
                        `(create-buffer (id ,_) (invoke 100) (name "*outline*") (text "") (show #t))))
     ;; Showing and killing are the core's own commands, run by name.
     (check-match (map (lambda (r) (take r 2)) (reverse (mock-ran m)))
                  (list '("forward-char" ())
                        (list "switch-to-buffer" (list (? exact-nonnegative-integer?)))
                        '("kill-buffer" ("*outline*<2>"))
                        '("switch-to-buffer" (1))))
     (check-equal? (mock-current m) 1)

     (define-test-command! "pure-maker" #:effect 'pure (lambda () (create-buffer "no")))
     (check-match (mock-run! m "pure-maker") (list 'error "effect-denied" _))
     (define-test-command! "lost" #:effect 'local (lambda () (switch-to-buffer "nowhere")))
     (check-match (mock-run! m "lost") (list 'error "lisp-error" (regexp #rx"no buffer named")))
     (check-equal? (length (mock-buffers m)) 1))))

;; ---------------------------------------------------------------------------------------------
;; Elements

;; body > (h1#a "One", p > (a[href] "link"), section > (h2#b "Two", button "Go"), div[role=heading] "Three")
(define (add-page! m)
  (mock-add-node! m 2 '(element "body" ()
                                (element "h1" (("id" "a") ("class" "t")) "One")
                                (element "p" () (element "a" (("href" "x")) "link"))
                                (element "section" ()
                                         (element "h2" (("id" "b")) "Two")
                                         (element "button" () "Go"))
                                (element "div" (("role" "heading")) "Three"))))

; spec: lisp/control-library#R14
(test-case "elements by role or name arrive in one query, with a cursor when there are more"
  (call-with-session
   (lambda (m c)
     (define body (add-page! m))
     (define seen '())
     (define (note! v) (set! seen (cons v seen)))
     (define trips #f)
     (define-test-command! "outline" #:effect 'pure
       (lambda ()
         (set! trips (round-trips c (lambda () (note! (elements-by-role "heading" #:attributes '("id"))))))
         (note! (map element-info-tag (elements-by-tag '("a" "button"))))
         (note! (map element-info-tag (elements-by-role '("link" "button") body)))
         ;; A page at a time.
         (define-values (first-page next) (node-elements #f #:role "heading" #:limit 2))
         (note! (list (map element-info-tag first-page) (eqv? next (element-info-id (last first-page)))))
         (define-values (rest-page end) (node-elements #f #:role "heading" #:limit 2 #:after next))
         (note! (list (map element-info-tag rest-page) end))
         (note! (element-attribute (car first-page) "id"))))
     (check-equal? (mock-run! m "outline") '(ok))
     (check-equal? trips 1)
     (match-define (list headings by-tag by-role page-1 page-2 no-attribute) (reverse seen))
     (check-match headings
                  (list (element-info (? exact-nonnegative-integer?) "h1" "heading" #f '(("id" . "a")))
                        (element-info _ "h2" "heading" #f '(("id" . "b")))
                        (element-info _ "div" "heading" #f '())))
     (check-equal? by-tag '("a" "button"))
     (check-equal? by-role '("a" "button"))
     (check-equal? page-1 '(("h1" "h2") #t))
     (check-equal? page-2 '(("div") #f))
     (check-false no-attribute)
     (check-match (car (filter (lambda (d) (equal? (take (cdr (assq 'get (cdr d))) 1) '(elements)))
                               (received m 'query)))
                  `(query (id ,_) (buffer 1)
                          (get elements () (role "heading") ("id") ,(== max-elements-per-query) ())
                          (invoke 100)))

     (define-test-command! "confused" (lambda () (node-elements #f)))
     (check-match (mock-run! m "confused") (list 'error "lisp-error" (regexp #rx"exactly one")))
     (define-test-command! "nowhere" (lambda () (elements-by-tag "p" 4242)))
     (check-match (mock-run! m "nowhere") (list 'error "unknown-node" _)))))
