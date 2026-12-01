#lang racket/base
;; Protocol version 2 through the client, against the mock core: the tree API, base
;; revisions, cancelling, hooks through api.rkt, and lisp/init/page-commands.rkt.

(require rackunit
         racket/list
         racket/match
         "../api.rkt"
         "../client.rkt"
         "../mock-core.rkt"
         "../wire.rkt"
         "support.rkt")

(define (define-test-command! name proc #:effect [effect 'reversible])
  (register-command! name effect "" "tree-test.rkt" 1 proc))

(define page-commands-file (build-path lisp-dir "init" "page-commands.rkt"))

;; A page under the mock's document element: body#b > (p#one "first" , p#two "see " a "link").
(define (add-page! m)
  (mock-add-node! m 2 '(element "body" (("id" "b"))
                                (element "p" (("id" "one")) "first")
                                (element "p" (("id" "two")) "see "
                                         (element "a" (("href" "x") ("id" "l")) "link")))))

(test-case "wire forms of the tree operations and queries"
  (check-equal? (op-insert-node 4 #f "hi") '(insert-node 4 () (text "hi")))
  (check-equal? (op-insert-node '(new 0) 2 '(element "p" (("class" "x")) "a" (element "b" ())))
                '(insert-node (new 0) 2 (element "p" (("class" "x")) (text "a") (element "b" ()))))
  (check-equal? (op-remove-node 9) '(remove-node 9))
  (check-equal? (op-move-node 9 4 #f) '(move-node 9 4 ()))
  (check-equal? (op-set-attr 9 "class" #f) '(set-attr 9 "class" ()))
  (check-equal? (op-set-position 12 3) '(set-position 12 3))
  (check-equal? (ops-message 5 #f 1 (list (op-remove-node 9)) #:base 17)
                '(ops (id 5) (invoke ()) (buffer 1) (base 17) (list (remove-node 9))))
  (check-equal? (subscribe-message 6 "after-change") '(subscribe (id 6) (event "after-change")))
  (check-equal? (query-message 7 1 '(element-by-id 4 "main"))
                '(query (id 7) (buffer 1) (get element-by-id 4 "main")))
  (for ([get '((rev) (position) (focus) (document) (node 3) (text 3) (position-at 0)
               (offset-of 3 1) (text-property 0 "face"))])
    (check-not-exn (lambda () (query-message 1 1 get))))
  (check-exn exn:fail:contract? (lambda () (op-insert-node 4 #f 'sym)))
  (check-exn exn:fail:contract? (lambda () (op-insert-node 4 #f '(element "p" (("a"))))))
  (check-exn exn:fail:contract? (lambda () (op-set-attr '(old 1) "a" "b")))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(node "x"))))
  (check-equal? (decode-core-message '(cancel (id 8))) (cancel 8)))

; spec: core/tree#R41, lisp/control-library#R13
(test-case "a command reads and edits the tree, in the same batches as its text edits"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define body (add-page! m))
     (define seen #f)
     (define-test-command! "tree"
       (lambda ()
         (define two (element-by-id (buffer-document) "two"))
         (define link (element-by-id two "l"))
         (set! seen (list (current-buffer-id) (command-focus) (focused-node)
                          (node-kind two) (node-tag two) (node-role link) (node-role two)
                          (node-authority two) (node-parent two) (length (node-children two))
                          (node-attributes link) (node-attribute link "href")
                          (node-attribute link "nope") (node-text two)
                          (node-kind (current-buffer-id)) (buffer-position)
                          (buffer-offset-of 1 2) (buffer-offset-of two 0)
                          (buffer-text-property 0 "face") (element-by-id body "nope")))
         (buffer-insert! 0 "x")
         (node-set-attribute! link "class" "seen")
         (define note (node-insert! body 0 '(element "p" (("id" "note")) "note")))
         (node-set-attribute! note "class" "n")
         (node-move! link note #f)
         (node-remove! (element-by-id body "one"))
         (buffer-set-position! 1 2)))
     (check-equal? (mock-run! m "tree") '(ok))
     (define two (+ body 3))
     (check-equal? seen
                   (list 1 1 1 "element" "p" "link" #f "owned" body 2
                         '(("href" . "x") ("id" . "l")) "x" #f "see link" "text" '(1 . 0)
                         2 #f #f #f))
     (check-equal? (mock-text m) "xabc")
     (check-equal? (mock-point m) 2)
     (define note (car (mock-node-children m body)))
     (check-equal? (mock-node-attrs m note) '(("id" "note") ("class" "n")))
     (check-equal? (mock-node-text m note) "notelink")
     (check-equal? (mock-node-text m body) "notelinksee ")
     (check-equal? (length (mock-node-children m body)) 2)
     (check-equal? two (cadr (mock-node-children m body)))
     ;; A batch ends where the command needed an answer: the id of the node it inserted, then
     ;; a query.
     (check-equal? (map (lambda (b) (map car (cadr b))) (reverse (mock-batches m)))
                   '((insert set-attr insert-node) (set-attr move-node) (remove-node set-position)))
     (check-true (andmap (lambda (b) (equal? (car b) 100)) (mock-batches m))))))

; spec: core/tree#R41
(test-case "a refused tree operation fails the command and applies none of its batch"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define body (add-page! m))
     (define-test-command! "bad"
       (lambda ()
         (buffer-insert! 0 "x")
         (node-set-attribute! body "class" "c")
         (node-remove! 9999)))
     (check-match (mock-run! m "bad") (list 'error "unknown-node" _))
     (check-equal? (mock-text m) "abc")
     (check-equal? (mock-node-attrs m body) '(("id" "b")))
     (define-test-command! "no-tree" (lambda () (node-kind 9999)))
     (check-match (mock-run! m "no-tree") (list 'error "unknown-node" _)))))

; spec: lisp/control-library#R13
(test-case "without a core the tree API raises"
  (check-exn exn:fail? (lambda () (node-kind 1)))
  (check-exn exn:fail? (lambda () (focused-node))))

(test-case "batches name the revision they were made for, and a stale one is refused"
  (call-with-session
   #:text "abc" #:point 3
   (lambda (m c)
     (define gate (make-semaphore 0))
     (define started (make-semaphore 0))
     (define-test-command! "two-steps"
       (lambda ()
         (buffer-insert! 0 "1")
         (buffer-char-after 0)          ; flushes: the buffer is at revision 1
         (semaphore-post started)
         (semaphore-wait gate)
         (buffer-insert! 0 "2")))
     (define id (mock-invoke! m "two-steps"))
     (semaphore-wait started)
     (check-equal? (cadr (assq 'base (cdr (car (filter (lambda (d) (eq? (car d) 'ops))
                                                       (mock-messages m))))))
                   0)
     ;; Someone else edits the buffer while the command is running.
     (check-equal? (client-apply-ops c 1 #f (list (op-insert 0 "user "))) 2)
     (semaphore-post gate)
     (check-match (mock-wait-done m) (list (== id) 'error "stale" _))
     (check-equal? (mock-text m) "user 1abc")
     ;; Outside an invoke the caller chooses.
     (check-exn (lambda (e) (equal? (exn:fail:edom-kind e) "stale"))
                (lambda () (client-apply-batch c 1 #f (list (op-insert 0 "z")) #:base 0)))
     (define-values (rev nodes) (client-apply-batch c 1 #f (list (op-insert 0 "z")) #:base 2))
     (check-equal? (list rev nodes) '(3 ())))))

; spec: input/commands#R49, input/commands#R51, input/commands#R52, lisp/runtime#R35
(test-case "cancel stops a running command and one that has not started"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define started (make-semaphore 0))
     (define ran '())
     (define-test-command! "spin"
       (lambda ()
         (buffer-insert! 0 "queued and dropped")
         (semaphore-post started)
         (let loop () (sleep 0.001) (loop))))
     (define-test-command! "after" (lambda () (set! ran (cons 'after ran)) (buffer-insert! 0 "ok")))
     (define spin (mock-invoke! m "spin"))
     (define never (mock-invoke! m "after"))
     (define last (mock-invoke! m "after"))
     (semaphore-wait started)
     (mock-cancel! m never)
     (mock-cancel! m 4242)              ; unknown: ignored
     (mock-cancel! m spin)
     (check-match (mock-wait-done m) (list (== spin) 'error "cancelled" _))
     (check-match (mock-wait-done m) (list (== never) 'error "cancelled" _))
     (check-equal? (mock-wait-done m) (list last 'ok))
     (check-equal? ran '(after))
     (check-equal? (mock-text m) "okabc")
     ;; The runtime is as usable as before.
     (check-equal? (mock-run! m "after") '(ok))
     (mock-cancel! m spin)              ; finished: ignored
     (check-equal? (mock-run! m "after") '(ok)))))

; spec: input/commands#R49, input/commands#R51, input/commands#R52, lisp/runtime#R35
(test-case "a command blocked on a reply can be cancelled"
  (reset-registry!)
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (define c
    (let ()
      (define t (thread (lambda ()
                          (read-frame core-in)
                          (write-frame (quote (welcome (protocol 29))) core-out))))
      (begin0 (connect-client lisp-in lisp-out)
        (thread-wait t))))
  (define-test-command! "stuck" (lambda () (buffer-char-after 0)))
  (define loop (thread (lambda () (client-run c))))
  (write-frame '(invoke (id 1) (command "stuck") (args ()) (buffer 1) (point 0) (point-max 0) (rev 0)
                        (focus 1) (prefix-arg ()) (deadline-ms 4))
               core-out)
  (check-equal? (car (read-frame core-in)) 'query)
  (write-frame '(cancel (id 1)) core-out)
  (check-match (read-frame core-in) (list 'done '(id 1) (list 'error "cancelled" _)))
  (close-output-port core-out)
  (check-not-false (sync/timeout 5 loop))
  (reset-registry!))

(test-case "add-hook subscribes and its handlers see tree changes"
  (call-with-session
   (lambda (m c)
     (define seen '())
     (add-hook 'after-change-functions
               (lambda (h) (set! seen (cons (list (hook-kind h) (hook-tree h)) seen))))
     (define-test-command! "mark" void)
     (check-equal? (mock-run! m "mark") '(ok))
     (check-match (mock-subscriptions m) (list (list "after-change-functions" (? integer?))))
     (mock-send-hook! m #:kind 'redo #:tree '((moved 9 4) (removed 7 4)))
     (check-equal? (mock-run! m "mark") '(ok))
     (check-equal? seen '((redo ((moved 9 4) (removed 7 4))))))))

; spec: lisp/control-library#R83
(test-case "add-hook runs a function on a named event with its arguments; remove-hook stops it"
  (call-with-session
   (lambda (m c)
     (define seen '())
     (define (saved buffer) (set! seen (cons buffer seen)))
     (define (quiet) (set! seen (cons 'quiet seen)))
     (add-hook 'after-save-hook saved)
     (add-hook 'after-save-hook saved) ; added once
     (add-hook "after-save-hook" quiet)
     (client-wait-for-registrations! c)
     (check-equal? (map car (mock-subscriptions m)) '("after-save-hook" "after-save-hook"))
     (check-equal? (hook-functions 'after-save-hook) (list saved quiet))
     (define-test-command! "mark" void)
     ;; Hooks and invokes are served in arrival order: the event before the command.
     (mock-send-event! m "after-save-hook" 12)
     (check-equal? (mock-run! m "mark") '(ok))
     (check-equal? (reverse seen) '(12 quiet))
     (check-true (remove-hook 'after-save-hook saved))
     (check-false (remove-hook 'after-save-hook saved))
     (client-wait-for-registrations! c)
     (check-equal? (length (mock-subscriptions m)) 1)
     (mock-send-event! m "after-save-hook" 13)
     (check-equal? (mock-run! m "mark") '(ok))
     (check-equal? (reverse seen) '(12 quiet quiet))
     (check-equal? (hook-functions 'after-save-hook) (list quiet)))))

; spec: lisp/runtime#R43
(test-case "a hook's run: its functions have its buffer current, edit it and run commands"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define seen '())
     (define (stamp buffer)
       (set! seen (cons (list buffer (current-buffer-id) (buffer-point-max)) seen))
       (buffer-set-point! 0)
       (buffer-insert! 0 "["))
     (define (fails) (buffer-insert! 0 "lost") (error "this one fails"))
     (add-hook 'after-save-hook stamp)
     (add-hook 'after-save-hook fails)
     ;; A command named in a hook runs as one.
     (add-hook 'after-save-hook 'toy-native)
     (client-wait-for-registrations! c)
     (check-equal? (hook-functions 'after-save-hook) (list stamp fails 'toy-native))
     (mock-define-native! m "toy-native" 'local (lambda (m args prefix) #f))
     ;; Protocol 16: the event names the invoke its functions run as and their buffer.
     (define run (mock-send-event! m "after-save-hook" #:run 1 1))
     (define done (mock-wait-done m))
     (check-equal? done (list run 'ok))
     (check-equal? seen '((1 1 3)))
     ;; The first function's edit was sent as the run's; the failing one's was dropped.
     (check-equal? (mock-text m) "[abc")
     (check-not-false
      (for/or ([r (in-list (mock-requests m))])
        (and (eq? (car r) 'ops) (equal? (assq 'invoke (cdr r)) (list 'invoke run)))))
     ;; The command ran for the run, in its buffer; a mode would have been turned on.
     (check-equal? (map car (mock-ran m)) '("toy-native"))
     (reset-registry!))))

; spec: lisp/runtime#R66
(test-case "a hook's run cancelled while it is still queued never runs (protocol 6, cancel)"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (define started (make-semaphore 0))
     (define ran #f)
     (add-hook 'after-save-hook (lambda (buffer) (set! ran #t)))
     (client-wait-for-registrations! c)
     (define-test-command! "spin"
       (lambda ()
         (semaphore-post started)
         (let loop () (sleep 0.001) (loop))))
     (define spin (mock-invoke! m "spin"))
     (semaphore-wait started)
     (define run (mock-send-event! m "after-save-hook" #:run 1 1))
     (mock-cancel! m run)
     (mock-cancel! m spin)
     (check-match (mock-wait-done m) (list (== spin) 'error "cancelled" _))
     (check-match (mock-wait-done m) (list (== run) 'error "cancelled" _))
     (check-false ran)
     ;; A later run of the hook runs.
     (define again (mock-send-event! m "after-save-hook" #:run 1 1))
     (check-equal? (mock-wait-done m) (list again 'ok))
     (check-true ran)
     (reset-registry!))))

; spec: lisp/runtime#R44
(test-case "a hook's run that says where point is: its functions know it without asking"
  (call-with-session
   #:text "abc" #:point 2
   (lambda (m c)
     (define seen '())
     (define (stamp buffer)
       (set! seen (cons (list (buffer-point) (buffer-point-max)) seen))
       (buffer-insert! (buffer-point) "|"))
     (add-hook 'after-save-hook stamp)
     (client-wait-for-registrations! c)
     (define before (length (mock-requests m)))
     (define run (mock-send-event! m "after-save-hook" #:run 1 #:place? #t 1))
     (check-equal? (mock-wait-done m) (list run 'ok))
     (check-equal? seen '((2 3)))
     (check-equal? (mock-text m) "ab|c")
     ;; One request, the batch, based on the revision the event carried.
     (define asked (drop (mock-requests m) before))
     (check-match asked (list `(ops (id ,_) (invoke ,(== run)) (buffer 1) (base 0) ,_)))
     (reset-registry!))))

(test-case "zap-element removes the block around the focused node"
  (call-with-session
   #:text "abc" #:point 0
   (lambda (m c)
     (load-fresh! page-commands-file)
     (client-wait-for-registrations! c)
     (check-equal? (client-registration-errors c) '())
     ;; The file also defines the heading commands and the outline, which need a core that
     ;; maps nodes to places in the text; tests/integration/tests/web.rs and protocol3.rs
     ;; run them against the real one.
     (check-equal? (sort (map car (mock-commands m)) string<?)
                   '("page-next-heading" "page-outline" "page-previous-heading" "zap-element"))
     ;; Its `C-c` keys are an example's (lisp/examples/page-keys.rkt, decision 0129).
     (check-false (member '("page" "C-c z" "zap-element") (mock-bindings m)))
     (check-not-false (member '("eww-mode-map/normal" "] ]" "page-next-heading") (mock-bindings m)))
     (define body (add-page! m))
     ;; The mock's focus is always the buffer's leaf, which is in no block.
     (check-match (mock-run! m "zap-element")
                  (list 'error "control-error" (regexp #rx"no block element")))
     (check-equal? (length (mock-node-children m body)) 2))))
