#lang racket/base
;; Protocol client (docs/reference/protocol.md, Lisp side): handshake, request/reply correlation, the
;; protocol-backed buffer backend, registration sinks, the invoke loop and the GC monitor.
;;
;; Threads:
;;   - the reader thread is the only reader of the socket. It hands replies to whoever waits
;;     for them and queues `invoke` and `hook` messages as events;
;;   - the thread that calls `client-run`, the invoke loop, takes the events one at a time, in
;;     arrival order, and runs hook handlers and process callbacks itself;
;;   - each command a key or `M-x` started runs on a thread of its own, a command thread,
;;     while the invoke loop waits for it to end or to park. A command that waits for the
;;     reply to a `run-command` runs, on its thread, the invokes the core sends for that
;;     request (a Lisp command run from a Lisp command), so commands nest. A command that
;;     waits for the owner to answer a prompt (protocol 14, decision 0075) parks: the invoke
;;     loop goes on with the next events, and the answer, when it comes, is an event that
;;     hands the loop back to the parked thread. So commands never run side by side, and
;;     one waiting for the owner holds nothing up;
;;   - the GC monitor thread sends `gc-pause`.
;; Every frame is written while holding the client's lock, so frames never interleave.

(require "api.rkt"
         "error.rkt"
         "package.rkt"
         "wire.rkt")

(provide (protect-out client?
         connect-client
         client-install-sinks!
         call-with-client-sinks
         client-registration-errors
         client-wait-for-registrations!
         client-send-ready!
         client-start-gc-monitor!
         client-add-hook-handler!
         client-process-backend
         client-processes-running
         client-run
         client-run-waiting!
         client-close!
         client-closed?
         client-close-reason
         client-requests
         client-round-trips
         client-query
         client-apply-ops
         client-apply-batch
         make-protocol-backend
         current-invoke
         client-parked
         default-runtime-name
         current-request-id-base)
         (struct-out exn:fail:edom))

;; The first request id less one (`--id-base`): the sandboxed runtime numbers its requests
;; from the core's base, which names its prompts in the core (spec/security/broker.md#R64).
(define current-request-id-base (make-parameter 0))

(define-logger edom)

(define default-runtime-name
  (format "racket-~a ~a" (if (eq? (system-type 'vm) 'chez-scheme) "cs" (system-type 'vm)) (version)))

;; The `invoke` being run (a wire.rkt `invoke` struct: args, prefix-arg, deadline-ms, ...), or #f.
;; This is the wire-level view, for code that already depends on this client. Front ends read
;; the prefix argument and the args from api.rkt's `current-invoke-context`, which is set from
;; the same message.
(define current-invoke (make-parameter #f))

(struct client
  (in
   out
   lock                        ; held while allocating ids and writing frames
   [next-id #:mutable]
   pending                     ; request id -> pending
   events                      ; queue of invoke | hook | bad-invoke | 'closed
   closed-sema                 ; posted once the connection is closed
   [closed? #:mutable]
   [close-reason #:mutable]    ; #f for a clean close, else a string
   hooks                       ; handler id -> (cons event procedure)
   [unacked #:mutable]         ; registration requests not yet waited for
   [registration-errors #:mutable]
   [requests #:mutable]        ; requests sent
   [round-trips #:mutable]     ; writes that carried requests
   [runner #:mutable]          ; the thread running the current invoke, or #f
   [running-id #:mutable]      ; the id of the invoke being run, or #f
   [cancelled #:mutable]       ; ids of invokes cancelled before they started
   [break-sent #:mutable]      ; the id of the invoke a break was sent for, or #f
   [waiting #:mutable]         ; invokes queued and not yet started
   processes                   ; process id -> proc-handlers, for the processes started here
   turns))                     ; turn -> thread, for the commands parked waiting for the owner

;; What to do with what a process started by this runtime prints and how it ends. `buffer`
;; is the buffer the callbacks run in, or #f.
;; `package` is the package that started the process: its callbacks run as that package.
;; `chain`: the chain it was started in, which its callbacks keep (principals R66).
(struct proc-handlers (on-output on-exit buffer package chain))

;; An invoke in the event queue. `waited?` is whether another invoke was running or queued
;; when it arrived: then the point, point-max and revision it was sent with describe the
;; buffer before those commands ran and are not used.
(struct queued (invoke waited?))

;; A command thread's turn (decision 0075): it posts `yielded` when it parks to wait for
;; the owner, and waits on `resume` until the invoke loop hands the turn back.
(struct turn (yielded resume))
;; The event that hands a parked command its turn back: the reply it waited for is in.
(struct resumed (turn))

;; The turn of the command thread running now, or #f outside a command thread.
(define current-turn (make-parameter #f))

;; One request awaiting its reply. `result` becomes a `reply` struct, or 'closed. `serving`
;; is #f except for a `run-command`.
(struct pending (sema [result #:mutable] on-reply serving))

;; What a `run-command` request waits for besides its reply: the invokes the core sends for
;; it, which name the request. `sema` counts `items`. Once `closed?` nobody waits any more.
;; `items` and `closed?` are read and written under the client's lock.
(struct serving (sema [items #:mutable] [closed? #:mutable]))

;; What an invoke is answered with when it will not be run because the command it was to
;; run for is over.
(define nobody-waits (cons "cancelled" "the command that asked for this one is over"))

(struct bad-invoke (id message))

;; A FIFO queue between threads. The library's asynchronous channels would do, but they pull in
;; the contract system, which costs more to load than the rest of the runtime together.
;; Two lists, the front in order and the back reversed, so that putting and taking each
;; cost time independent of the queue's length (spec/lisp/runtime.md#R98): a backlog of n
;; events costs O(n), not O(n^2), on the reader thread that also delivers every reply.
(struct queue (ready lock [front #:mutable] [back #:mutable]))

(define (make-queue) (queue (make-semaphore 0) (make-semaphore 1) '() '()))

(define (queue-put! q v)
  (call-with-semaphore (queue-lock q)
                       (lambda () (set-queue-back! q (cons v (queue-back q)))))
  (semaphore-post (queue-ready q)))

(define (queue-get! q)
  (semaphore-wait (queue-ready q))
  (call-with-semaphore (queue-lock q)
                       (lambda ()
                         (when (null? (queue-front q))
                           (set-queue-front! q (reverse (queue-back q)))
                           (set-queue-back! q '()))
                         (begin0 (car (queue-front q))
                           (set-queue-front! q (cdr (queue-front q)))))))

;; Whether anything waits in `q`. Called under the client's lock, not the queue's: a
;; moment's answer, as the old `(pair? (queue-items q))` was.
(define (queue-waiting? q)
  (or (pair? (queue-front q)) (pair? (queue-back q))))

(define (raise-closed)
  (raise-edom-error "connection-closed" "the connection to the core is closed"))

;; ---------------------------------------------------------------------------------------------
;; Connecting

;; Perform the handshake over `in`/`out` and start the reader thread. Raises exn:fail:edom with
;; kind "handshake" if the core does not answer `hello` with a matching `welcome`.
(define (connect-client in out #:runtime [runtime default-runtime-name])
  (write-frame (hello-message runtime) out)
  (define answer
    (with-handlers ([exn:fail:wire?
                     (lambda (e) (raise-edom-error "handshake" "~a" (exn-message e)))])
      (define datum (read-frame in))
      (if (eof-object? datum) datum (decode-core-message datum))))
  (cond
    [(eof-object? answer)
     (raise-edom-error "handshake"
                        "the core closed the connection without a welcome (it speaks another protocol version than ~a?)"
                        protocol-version)]
    [(and (welcome? answer) (= (welcome-protocol answer) protocol-version)) (void)]
    [(welcome? answer)
     (raise-edom-error "handshake"
                        "the core speaks protocol ~a, this runtime speaks ~a"
                        (welcome-protocol answer)
                        protocol-version)]
    [else (raise-edom-error "handshake" "expected welcome, got ~e" answer)])
  (define c
    (client in out (make-semaphore 1) (add1 (current-request-id-base)) (make-hasheqv) (make-queue) (make-semaphore 0)
            #f #f (make-hasheqv) '() '() 0 0 #f #f '() #f 0 (make-hasheqv) (make-hasheq)))
  (thread (lambda () (reader-loop c)))
  c)

(define (reader-loop c)
  (define datum
    (with-handlers ([exn:fail? values])
      (read-frame (client-in c))))
  (cond
    [(eof-object? datum) (shutdown! c #f)]
    [(exn? datum) (shutdown! c (exn-message datum))]
    [else
     (dispatch! c datum)
     (reader-loop c)]))

(define (dispatch! c datum)
  (define message
    (with-handlers ([exn:fail:wire:malformed? values])
      (decode-core-message datum)))
  (cond
    [(reply? message)
     (define p (hash-ref (client-pending c) (reply-id message) #f))
     (cond
       [p
        (hash-remove! (client-pending c) (reply-id message))
        (set-pending-result! p message)
        (when (pending-on-reply p) ((pending-on-reply p) message))
        (semaphore-post (pending-sema p))]
       [else (log-edom-warning "reply to unknown request ~a" (reply-id message))])]
    [(and (invoke? message) (invoke-request message))
     ;; An invoke for a `run-command`: hand it to the command that waits for that request.
     (define p (hash-ref (client-pending c) (invoke-request message) #f))
     (define s (and p (pending-serving p)))
     (define delivered?
       (and s
            (call-with-semaphore
             (client-lock c)
             (lambda ()
               (and (not (serving-closed? s))
                    (begin
                      (set-serving-items! s (append (serving-items s) (list message)))
                      (semaphore-post (serving-sema s))
                      #t))))))
     (unless delivered? (send-done! c (invoke-id message) nobody-waits))]
    [(invoke? message)
     (define waited?
       (call-with-semaphore
        (client-lock c)
        (lambda ()
          (begin0 (or (and (client-running-id c) #t) (positive? (client-waiting c)))
            (set-client-waiting! c (add1 (client-waiting c)))))))
     (queue-put! (client-events c) (queued message waited?))]
    [(or (hook? message) (named-hook? message))
     ;; Where point and the end of the buffer were when the core sent it describe the
     ;; buffer the functions see only if nothing runs or waits to run before them: as for
     ;; an invoke that waited, they are not used otherwise.
     (define waited?
       (call-with-semaphore
        (client-lock c)
        (lambda ()
          (or (and (client-running-id c) #t)
              (positive? (client-waiting c))
              (queue-waiting? (client-events c))))))
     (when waited?
       (if (hook? message) (set-hook-place! message #f) (set-named-hook-place! message #f)))
     (queue-put! (client-events c) message)]
    [(or (process-output? message) (process-exit? message))
     (queue-put! (client-events c) message)]
    [(setting? message) (queue-put! (client-events c) message)]
    [(advice-state? message) (set-inactive-advice! (advice-state-inactive message))]
    [(load-package? message) (queue-put! (client-events c) message)]
    [(run-config? message) (queue-put! (client-events c) message)]
    [(grant? message)
     (grant-package! (grant-package message) (grant-kind message) (grant-target message))]
    [(cancel? message) (request-cancel! c (cancel-id message))]
    [(unknown-message? message)
     (log-edom-warning "ignoring message with unknown tag ~a" (unknown-message-tag message))]
    [(welcome? message) (log-edom-warning "ignoring a second welcome")]
    [(and (eq? (exn:fail:wire:malformed-tag message) 'invoke)
          (exn:fail:wire:malformed-id message))
     ;; The invoke can still be answered, in its turn.
     (queue-put! (client-events c)
                        (bad-invoke (exn:fail:wire:malformed-id message) (exn-message message)))]
    [(and (eq? (exn:fail:wire:malformed-tag message) 'reply)
          (hash-ref (client-pending c) (exn:fail:wire:malformed-id message) #f))
     ;; Whoever waits for this reply must not wait forever: fail the request instead.
     (dispatch! c `(reply (id ,(exn:fail:wire:malformed-id message))
                          (error "bad-message" ,(exn-message message))))]
    [else (log-edom-warning "ignoring ~a" (exn-message message))]))

;; Mark the connection closed, wake everything that waits on it and close the ports.
(define (shutdown! c reason)
  (define first?
    (call-with-semaphore (client-lock c)
                         (lambda ()
                           (begin0 (not (client-closed? c))
                             (set-client-closed?! c #t)))))
  (when first?
    (set-client-close-reason! c reason)
    (when reason (log-edom-warning "connection lost: ~a" reason))
    (for ([p (in-list (hash-values (client-pending c)))])
      (set-pending-result! p 'closed)
      (semaphore-post (pending-sema p)))
    (hash-clear! (client-pending c))
    (semaphore-post (client-closed-sema c))
    (queue-put! (client-events c) 'closed)
    (with-handlers ([exn:fail? void]) (close-output-port (client-out c)))
    (with-handlers ([exn:fail? void]) (close-input-port (client-in c)))))

;; Close the connection from this side. The invoke loop returns.
(define (client-close! c) (shutdown! c #f))

;; ---------------------------------------------------------------------------------------------
;; Sending

(define (write-frames! c frames)
  (with-handlers ([exn:fail? (lambda (e) (raise-closed))])
    (write-bytes (apply bytes-append frames) (client-out c))
    (flush-output (client-out c))))

;; Send a message that expects no reply. A break (a cancelled command) waits until the frame
;; is out: half a frame would end the connection.
(define (send-notification! c datum)
  (define frame (frame-bytes datum))
  (parameterize-break #f
    (call-with-semaphore (client-lock c)
                         (lambda ()
                           (when (client-closed? c) (raise-closed))
                           (write-frames! c (list frame))))))

;; Send several requests in one write and return their pendings in order. Each builder maps a
;; fresh request id to a message. Ids are allocated and frames written under one lock, so ids
;; go out in increasing order.
(define (send-requests! c builders
                        #:on-reply [on-reply #f]
                        #:registration? [registration? #f]
                        #:serving [serving #f])
  ;; The chain of the code that asks, taken in its thread (protocol 22, principals R66).
  (define chain (current-chain))
  (parameterize-break #f
    (send-requests/unbroken! c builders on-reply registration? serving chain)))

(define (send-requests/unbroken! c builders on-reply registration? serving [chain '()])
  (call-with-semaphore
   (client-lock c)
   (lambda ()
     (when (client-closed? c) (raise-closed))
     (define first-id (client-next-id c))
     ;; Encode everything before touching any state: a builder or the encoder may raise.
     ;; A request made in a chain is preceded by the chain it is made in.
     (define frames
       (for/list ([build (in-list builders)] [id (in-naturals first-id)])
         (define request (frame-bytes (build id)))
         (if (null? chain)
             request
             (bytes-append (frame-bytes (chain-message id chain)) request))))
     (define pendings
       (for/list ([build (in-list builders)] [id (in-naturals first-id)])
         (define p (pending (make-semaphore 0) #f on-reply serving))
         (hash-set! (client-pending c) id p)
         p))
     (set-client-next-id! c (+ first-id (length builders)))
     (when registration? (set-client-unacked! c (append pendings (client-unacked c))))
     (set-client-requests! c (+ (client-requests c) (length builders)))
     (set-client-round-trips! c (add1 (client-round-trips c)))
     (write-frames! c frames)
     pendings)))

;; Wait for the reply. Returns the `reply` struct; raises if the connection closed first.
(define (await-reply p)
  (semaphore-wait (pending-sema p))
  (semaphore-post (pending-sema p))
  (define r (pending-result p))
  (if (reply? r) r (raise-closed)))

(define (reply->value r)
  (if (reply-ok? r)
      (reply-value r)
      (raise (exn:fail:edom (reply-message r) (current-continuation-marks) (reply-kind r)))))

;; One query round trip outside any batching, e.g. (client-query c 1 '(point-max)).
(define (client-query c buffer get)
  ;; The invoke that asks names whose query it is (version 20, browser-security R29), and the
  ;; package whose code asks (version 21, principals R57).
  (define invoke (current-invoke-id))
  (define package (binding-package))
  (reply->value
   (await-reply
    (car (send-requests! c (list (lambda (id) (query-message id buffer get #:invoke invoke
                                                             #:package package))))))))

;; One `ops` round trip. `invoke-id` is an invoke id or #f; `base` is a revision the buffer
;; must still have, or #f. Returns the buffer's new revision and the ids of the nodes the
;; batch's `insert-node` operations created.
(define (client-apply-batch c buffer invoke-id ops #:base [base #f])
  (define package (binding-package))
  (define v
    (reply->value
     (await-reply
      (car (send-requests! c (list (lambda (id) (ops-message id invoke-id buffer ops #:base base
                                                             #:package package))))))))
  (values (ops-reply-rev v) (ops-reply-nodes v)))

;; Like `client-apply-batch`, returning only the buffer's new revision.
(define (client-apply-ops c buffer invoke-id ops)
  (define-values (rev _nodes) (client-apply-batch c buffer invoke-id ops))
  rev)

;; The answer to `ops` is `(REV (NODE ...))`.
(define (ops-reply-rev v)
  (unless (and (list? v) (= (length v) 2) (exact-nonnegative-integer? (car v)) (list? (cadr v)))
    (raise-edom-error "bad-message" "the core answered ~e to ops" v))
  (car v))
(define (ops-reply-nodes v) (cadr v))

;; Send `run-command` for invoke `invoke-id` and wait for the reply. While waiting, run the
;; invokes the core sends for this request: the command asked for is a Lisp command, and
;; this thread is the one that runs commands. Returns the reply's value, `(REV PROMPT VALUE)`.
(define (run-command-request! c invoke-id buffer name args prefix-arg)
  (define original? (current-run-original?))
  ;; The package whose code runs it, which the core takes over the invoke's when it is not
  ;; the owner's (principals R57): a hook function's, a timer's, remote control's `eval`.
  (define package (binding-package))
  (serving-request!
   c
   (lambda (id) (run-command-message id invoke-id buffer name args prefix-arg package
                                     #:original? original? #:positions? #t))))

;; Send `call` of function `name` with `args` (protocol 26, decision 0184) and wait for its
;; value, running meanwhile the invoke the core sends for it when the function is this
;; runtime's: another guarded package's, which the core decided this code may call.
(define (call-request! c invoke-id name args)
  (define package (binding-package))
  (serving-request! c (lambda (id) (call-message id invoke-id name args package))))

;; The runtime's `current-function-caller`: a call through the core for the invoke whose code
;; runs now, if any.
(define ((function-caller c) name args)
  (call-request! c (current-invoke-id) name args))

;; The runtime's `current-function-checker`: whether the core's registry has a function
;; `name` (the `fboundp` query of protocol 26).
(define ((function-checker c) name)
  (eq? #t (client-query c 0 `(fboundp ,name))))

;; Hooks of the registry and services (protocol 28, decision 0186).
(define (send-hook-definition! c d)
  (register! c
             (format "define-hook ~s" (hook-definition-name d))
             (lambda (id)
               (define-hook-message id (hook-definition-name d) (hook-definition-doc d)
                                    (hook-definition-args d)
                                    #:owner-only? (hook-definition-owner-only? d)
                                    #:package (let ([p (hook-definition-package d)])
                                                (and p (format "~a" p)))))
             #:at (hook-definition-at d)))

(define (send-service-provision! c d)
  (register! c
             (format "provide-service ~s" (service-provision-service d))
             (lambda (id)
               (provide-service-message id (service-provision-service d)
                                        (service-provision-function d)
                                        (let ([p (service-provision-package d)])
                                          (and p (format "~a" p)))))
             #:at (service-provision-at d)))

;; The runtime's `current-hook-runner`: a run of a hook, for the invoke whose code runs now.
(define ((hook-runner c) name args)
  (define package (binding-package))
  (define invoke (current-invoke-id))
  (request! c (lambda (id) (run-hook-message id invoke name args package))))

;; The runtime's `current-hook-checker`: the `hookp` query of protocol 28.
(define ((hook-checker c) name)
  (eq? #t (client-query c 0 `(hookp ,name))))

;; The runtime's `current-service-setter`: a pushed answer, for the invoke whose code runs
;; now.
(define ((service-setter c) service buffer value)
  (define package (binding-package))
  (define invoke (current-invoke-id))
  (request! c (lambda (id) (service-set-message id invoke service buffer value package))))

;; Send the request `build` makes and wait for its reply. While waiting, run the invokes the
;; core sends for this request (a Lisp command it runs, a function it calls): this thread is
;; the one that runs commands, and the code that asked waits on it.
;;
;; A break (the command is being cancelled) or an error ends the wait. Invokes for the
;; request that arrive after that, or that were not run, are answered `done (error
;; "cancelled" ...)` so that the core does not wait for them.
(define (serving-request! c build)
  (define s (serving (make-semaphore 0) '() #f))
  (define p (car (send-requests! c (list build) #:serving s)))
  (define (take!)
    (call-with-semaphore (client-lock c)
                         (lambda ()
                           (begin0 (car (serving-items s))
                             (set-serving-items! s (cdr (serving-items s)))))))
  (define (close!)
    (define left
      (call-with-semaphore (client-lock c)
                           (lambda ()
                             (set-serving-closed?! s #t)
                             (begin0 (serving-items s)
                               (set-serving-items! s '())))))
    (for ([inv (in-list left)]) (send-done! c (invoke-id inv) nobody-waits)))
  ;; Breaks are off except while waiting and inside a nested command's body, so a cancel
  ;; cannot separate taking an invoke from answering it.
  (dynamic-wind
   void
   (lambda ()
     (parameterize-break #f
       (let loop ()
         (define what
           (sync/enable-break
            (wrap-evt (semaphore-peek-evt (pending-sema p)) (lambda (_) 'reply))
            (wrap-evt (serving-sema s) (lambda (_) 'invoke))))
         (when (eq? what 'invoke)
           (run-nested-invoke! c (take!))
           (loop)))))
   close!)
  (reply->value (await-reply p)))

;; How many commands are parked, waiting for the owner to answer their prompt.
(define (client-parked c) (hash-count (client-turns c)))

;; Flush the edits of the buffer the running code edits and forget what is known of it:
;; set by each command and `with-current-buffer` (the backend's `flush!` with forget?).
(define current-backend-flush (make-parameter void))

;; Read an answer in the minibuffer (protocol 14's `read-from-minibuffer`, decision 0075) for
;; invoke `invoke-id`, or (protocol 15, decision 0094) for code outside any invoke when it is
;; #f: a hook function, a process callback, an init file, as the package that runs it. Return
;; the answer, a string. The code's edits are sent first, so the owner sees them. While the
;; owner answers, the code's thread is parked: the invoke loop goes on with other commands,
;; hooks and callbacks, and the reply, when it comes, is an event that gives this thread its
;; turn back. Then what is known of the buffer is asked again, since others may have edited
;; it meanwhile. The error kind "quit" is the owner leaving the prompt (C-g), which the
;; caller raises as any error. Only code on a thread of its own can park (`current-turn`):
;; the invoke loop's own work (a setting's watcher) cannot ask.
(define (read-from-minibuffer-request! c invoke-id prompt initial candidates require-match?
                                       history category kind [dir #f] [default #f])
  (define t (current-turn))
  (unless t
    (raise-edom-error "not-running"
                      "a prompt waits for the owner in a command, a hook function, a process callback or an init file, not here"))
  ((current-backend-flush) #t)
  ;; Whose prompt it is, inside an invoke too (version 21, principals R57): the package
  ;; whose code asks, which the core takes over the invoke's when it is not the owner's.
  (define package (current-package))
  (define p
    (car (send-requests!
          c
          (list (lambda (id)
                  (read-from-minibuffer-message id invoke-id prompt initial candidates
                                                require-match? #:history history
                                                #:category category #:kind kind
                                                #:package (and package (format "~a" package))
                                                #:dir dir #:default default)))
          #:on-reply (lambda (r) (queue-put! (client-events c) (resumed t))))))
  (define id (client-running-id c))
  (parameterize-break #f
    (hash-set! (client-turns c) t (current-thread))
    (set-running! c #f)
    (semaphore-post (turn-yielded t))
    (semaphore-wait (turn-resume t))
    (set-running! c id))
  (reply->value (await-reply p)))

;; The reader of code outside any invoke (decision 0094): its prompts are its package's.
(define ((outside-reader c) prompt initial candidates require-match? history category kind
                            [dir #f] [default #f])
  (read-from-minibuffer-request! c #f prompt initial candidates require-match? history category
                                 kind dir default))

;; Run `thunk` on a thread of its own that may wait for the owner (as a command's does), and
;; return once it has ended or parked: the main file loads the init files this way, and what
;; is left of them runs from `client-run` after the answer (decision 0094).
(define (client-run-waiting! c thunk) (run-outside-command! c thunk))

;; Run code outside any invoke (a hook function, a process callback, a package's load, the
;; init files) on a thread of its own, its prompts its package's, and return once it has
;; ended or parked.
(define (run-outside-command! c thunk)
  (run-on-command-thread!
   c (lambda () (parameterize ([current-minibuffer-reader (outside-reader c)]) (thunk)))))

;; Run `thunk` on a command thread of its own and wait until it ends or parks.
(define (run-on-command-thread! c thunk)
  (define t (turn (make-semaphore 0) (make-semaphore 0)))
  (define th (thread (lambda () (parameterize ([current-turn t]) (thunk)))))
  (wait-for-turn t th))

(define (wait-for-turn t th)
  (sync (thread-dead-evt th) (turn-yielded t))
  (void))

;; Give a parked command its turn back and wait until it ends or parks again.
(define (resume-command! c t)
  (define th (hash-ref (client-turns c) t #f))
  (when th
    (hash-remove! (client-turns c) t)
    (semaphore-post (turn-resume t))
    (wait-for-turn t th)))

;; ---------------------------------------------------------------------------------------------
;; Registration

;; Registrations are sent without waiting for their replies, so loading an init file with many
;; definitions does not cost a round trip each. A rejected registration is recorded and said
;; (decision 0126) in *Messages*, with the file and line of the form that made it (`at`, set
;; by the control Lisp's forms through `current-registration-at`, else the file being
;; loaded), and also in the echo area unless a guarded package made it: an init file's
;; mistake is the owner's to see at once. `client-wait-for-registrations!` blocks until all
;; replies are in.

(define (register! c what build #:on-ok [on-ok #f] #:on-fail [on-fail #f]
                   #:at [at (registration-here)])
  (define package (current-package))
  (define where (or at (and package (format "~a" package))))
  (define echo? (not (package-guarded? package)))
  (define (on-reply r)
    (when (and on-ok (reply-ok? r)) (on-ok (reply-value r)))
    (unless (reply-ok? r)
      (when on-fail (on-fail))
      (define text (format "~a rejected: ~a: ~a" what (reply-kind r) (reply-message r)))
      (define said (if where (format "~a: ~a" where text) text))
      (set-client-registration-errors! c (cons text (client-registration-errors c)))
      (eprintf "edom: ~a\n" said)
      (with-handlers ([exn:fail? void])
        (send-notification! c (message-message said #:echo? echo?)))))
  (with-handlers ([exn:fail:edom?
                   (lambda (e) (log-edom-warning "~a not sent: ~a" what (exn-message e)))])
    (send-requests! c (list build) #:on-reply on-reply #:registration? #t))
  (void))

(define (send-command! c cmd)
  (register! c
             (format "define-command ~s" (command-name cmd))
             (lambda (id)
               (define-command-message id
                 (command-name cmd)
                 (command-effect cmd)
                 (command-doc cmd)
                 (command-source-file cmd)
                 (command-source-line cmd)
                 (command-package (command-name cmd))))))

(define (send-function! c d)
  (register! c
             (format "define-function ~s" (function-definition-name d))
             (lambda (id)
               (define-function-message id
                 (function-definition-name d)
                 (function-definition-effect d)
                 (function-definition-doc d)
                 (function-definition-file d)
                 (function-definition-line d)
                 (let ([p (function-definition-package d)]) (and p (format "~a" p)))))))

(define (send-package! c p)
  (register! c
             (format "define-package ~s" (package-manifest-name p))
             (lambda (id)
               (define-package-message id
                 (package-manifest-name p)
                 (package-manifest-kind p)
                 (package-manifest-version p)
                 (package-manifest-description p)
                 (package-manifest-depends p)
                 (package-manifest-source p)))))

;; The core answers with the setting's value now, which may have been set before it was
;; defined: it reaches the setting's handler in turn with the other events.
(define (send-setting! c d)
  (define name (setting-definition-name d))
  (register! c
             (format "define-setting ~s" name)
             (lambda (id)
               (define-setting-message id
                 name
                 (setting-definition-type d)
                 (setting-definition-default d)
                 (setting-definition-doc d)
                 (setting-definition-local? d)
                 (setting-definition-file d)
                 (setting-definition-line d)
                 (setting-definition-package d)))
             #:on-ok (lambda (value) (queue-put! (client-events c) (setting name value)))))

;; A minor mode (protocol 11, decision 0057).
(define (send-mode! c d)
  (register! c
             (format "define-mode ~s" (mode-definition-name d))
             (lambda (id)
               (define-mode-message id
                 (mode-definition-name d)
                 (mode-definition-doc d)
                 (mode-definition-global? d)
                 (mode-definition-lighter d)
                 (mode-definition-layer d)
                 (mode-definition-file d)
                 (mode-definition-line d)
                 (mode-definition-package d)
                 #:body? (and (mode-definition-body d) #t)
                 #:init-value? (mode-definition-init-value? d)))
             #:at (format "~a:~a" (mode-definition-file d) (mode-definition-line d))))


;; Advice (protocol 13, decisions 0060, 0185): the core keeps and decides it, names it in the
;; invokes it runs around, and says which is off while its package is disabled.
(define (send-advice! c a)
  ;; Its name is the package's to say: asked as the package (SEC-0081, SEC-0090).
  (define name
    (let ([n (call-as-package
              (advice-entry-package a)
              (lambda ()
                (define n (object-name (advice-entry-proc a)))
                (and n (string->immutable-string (format "~a" n)))))])
      (and (string? n) n)))
  (define invoke (current-invoke-id))
  ;; The core decides it (decision 0185): refused, it goes from this runtime too.
  (register! c (format "advice-add ~s" (advice-entry-name a))
             (lambda (id)
               (advise-message id (advice-entry-name a) (advice-entry-kind a) (advice-entry-how a)
                               (advice-entry-id a) name
                               (advice-entry-package a) #:depth (advice-entry-depth a)
                               #:invoke invoke #:label (advice-entry-label a)
                               #:source (advice-entry-source a)))
             #:on-fail (lambda () (advice-refused! (advice-entry-id a)))))

(define (send-unadvice! c id)
  (register! c (format "advice-remove ~a" id) (lambda (rid) (unadvise-message rid id))))

;; A major mode (protocol 13, decision 0061).
(define (send-derived-mode! c d)
  (register! c
             (format "define-derived-mode ~s" (derived-mode-definition-name d))
             (lambda (id)
               (define-derived-mode-message id
                 (derived-mode-definition-name d)
                 (derived-mode-definition-parent d)
                 (derived-mode-definition-doc d)
                 (derived-mode-definition-mode-name d)
                 (derived-mode-definition-layer d)
                 (derived-mode-definition-file d)
                 (derived-mode-definition-line d)
                 (derived-mode-definition-package d)
                 #:body? (and (derived-mode-definition-body d) #t)))))

;; Read a setting outside a command (protocol 10): the global value; with 'setting-type, its
;; type (protocol 14).
(define ((setting-reader c) name [what 'setting])
  (client-query c 0 `(,what ,name)))

;; The package whose code binds is named, so that the core holds a guarded one to its own
;; keymaps (spec/input/keymaps.md#R90); taken now, in the dynamic extent of the binding.
(define (binding-package)
  (define p (current-package))
  (and p (format "~a" p)))

;; The invoke whose code runs now, if any: the core takes the request's principal from it
;; (spec/security/principals.md#R48), so an owner's command a package runs binds as the package.
(define (current-invoke-id)
  (define inv (current-invoke))
  (and inv (invoke-id inv)))

;; `now` and the principals of `more` it lacks (principals R62).
(define (merge-chain now more)
  (append now (filter (lambda (p) (not (member p now))) more)))

(define (send-binding! c layer key command-name [label #f])
  (define package (binding-package))
  (define invoke (current-invoke-id))
  (if command-name
      (register! c
                 (format "bind-key ~s in layer ~s" key layer)
                 (lambda (id) (bind-key-message id layer key command-name label package #:invoke invoke)))
      (register! c
                 (format "unbind-key ~s in layer ~s" key layer)
                 (lambda (id) (unbind-key-message id layer key package #:invoke invoke)))))

(define (send-face! c d)
  ;; Called while the package that defines it runs (`register-face!`).
  (define package (current-package))
  (register! c
             (format "define-face ~s" (face-definition-name d))
             (lambda (id)
               (define-face-message id
                 (face-definition-name d)
                 (face-definition-doc d)
                 (face-definition-inherit d)
                 (face-definition-foreground d)
                 (face-definition-background d)
                 (face-definition-italic d)
                 (face-definition-bold d)
                 package))))

(define (send-label! c layer key label)
  (define package (binding-package))
  (define invoke (current-invoke-id))
  (register! c
             (format "label-key ~s in layer ~s" key layer)
             (lambda (id) (label-key-message id layer key label package #:invoke invoke))))

(define ((message-sink c) text)
  (with-handlers ([exn:fail? (lambda (e) (eprintf "edom: ~a\n" text))])
    (send-notification! c (message-message text))))

;; The core backend outside any invoke: while the init files load, they may run native
;; commands (`set-font`, `load-theme`) as their package (protocol 6). The core refuses
;; once `ready` is sent, and refuses packages that are not init files.
(define (loading-core-backend c)
  (define (none who)
    (lambda _ (raise-edom-error "not-running" "~a: no command is being run" who)))
  (core-backend
   ;; run-command
   (lambda (name args prefix-arg buffer)
     (define v
       (request! c (lambda (id)
                     (run-command-message id #f buffer name args prefix-arg (current-package)
                                          #:original? (current-run-original?)))))
     ;; (REV PROMPT VALUE) from a version 26 core: the command's value (decision 0184).
     (unless (and (list? v) (memv (length v) '(2 3)) (boolean? (cadr v)))
       (raise-edom-error "bad-message" "the core answered ~e to run-command" v))
     (if (= (length v) 3) (caddr v) '()))
   (none 'create-buffer)
   (none 'command-buffer)
   (none 'set-command-buffer!)))

(define (resend-registrations! c)
  (for ([p (in-list (registered-packages))]) (send-package! c p))
  (for ([d (in-list (registered-settings))]) (send-setting! c d))
  (for ([d (in-list (registered-faces))]) (send-face! c d))
  (for ([d (in-list (registered-modes))]) (send-mode! c d))
  (for ([d (in-list (registered-derived-modes))]) (send-derived-mode! c d))
  (for ([cmd (in-list (registered-commands))]) (send-command! c cmd))
  (for ([d (in-list (registered-functions))]) (send-function! c d))
  (for ([d (in-list (registered-hook-definitions))]) (send-hook-definition! c d))
  (for ([b (in-list (recorded-bindings))]) (apply send-binding! c b))
  (for ([h (in-list (recorded-hooks))]) (client-add-hook-handler! c h))
  (for ([d (in-list (registered-service-provisions))]) (send-service-provision! c d))
  (for ([a (in-list (recorded-advice))]) (send-advice! c a)))

;; Forward every later `register-command!` and `bind-key!` to the core, after sending what is
;; already in the registry. Sets the sink parameters for the current thread.
(define (client-install-sinks! c)
  (resend-registrations! c)
  (current-package-sink (lambda (p) (send-package! c p)))
  (current-setting-sink (lambda (d) (send-setting! c d)))
  (current-face-sink (lambda (d) (send-face! c d)))
  (current-mode-sink (lambda (d) (send-mode! c d)))
  (current-derived-mode-sink (lambda (d) (send-derived-mode! c d)))
  (current-setting-reader (setting-reader c))
  ;; Only the owner's runtime loads libraries as the owner (R72); the sandboxed ones never.
  (current-library-approver
   (and (zero? (current-request-id-base))
        (lambda (path) (client-query c 0 `(library-approval ,path)))))
  (current-command-sink (lambda (cmd) (send-command! c cmd)))
  (current-function-sink (lambda (d) (send-function! c d)))
  (current-function-caller (function-caller c))
  (current-function-checker (function-checker c))
  (current-hook-definition-sink (lambda (d) (send-hook-definition! c d)))
  (current-service-provision-sink (lambda (d) (send-service-provision! c d)))
  (current-hook-runner (hook-runner c))
  (current-hook-checker (hook-checker c))
  (current-service-setter (service-setter c))
  (current-binding-sink (lambda (layer key name [label #f]) (send-binding! c layer key name label)))
  (current-label-sink (lambda (layer key label) (send-label! c layer key label)))
  (current-message-sink (message-sink c))
  ;; Files the OS refuses the sandboxed runtime, asked of the core for the package whose code
  ;; runs (protocol 20, spec/security/broker.md#R66).
  (current-file-broker
   (lambda (op path data)
     (request! c (lambda (rid)
                   (file-message rid (symbol->string op) path
                                 #:data data
                                 #:invoke (current-invoke-id)
                                 #:package (binding-package))))))
  ;; The network, fetched by the core for the package whose code runs, under its grants
  ;; (protocol 24, spec/security/broker.md#R79): the sandbox has no network of its own.
  (current-net-broker
   (lambda (url)
     (request! c (lambda (rid)
                   (net-message rid url
                                #:invoke (current-invoke-id)
                                #:package (binding-package))))))
  (current-core-backend (loading-core-backend c))
  (current-hook-sink (lambda (h) (client-add-hook-handler! c h)))
  (current-unhook-sink (lambda (id) (client-remove-hook-handler! c id)))
  (current-advice-sink (lambda (a) (send-advice! c a)))
  (current-unadvice-sink (lambda (id) (send-unadvice! c id)))
  (current-buffer-switcher (buffer-switcher c #f #f void))
  (current-process-backend (client-process-backend c))
  (current-access-refused-sink (access-refused-sink c))
  (void))

;; Tell the core a guard refused a package (protocol version 5), so that it asks the owner.
(define ((access-refused-sink c) package kind target)
  (with-handlers ([exn:fail? void])
    (send-notification! c (access-refused-message package kind target))))

;; Like `client-install-sinks!`, but only for the dynamic extent of `thunk`.
(define (call-with-client-sinks c thunk)
  (resend-registrations! c)
  (parameterize ([current-package-sink (lambda (p) (send-package! c p))]
                 [current-setting-sink (lambda (d) (send-setting! c d))]
                 [current-face-sink (lambda (d) (send-face! c d))]
                 [current-mode-sink (lambda (d) (send-mode! c d))]
                 [current-derived-mode-sink (lambda (d) (send-derived-mode! c d))]
                 [current-setting-reader (setting-reader c)]
                 [current-command-sink (lambda (cmd) (send-command! c cmd))]
                 [current-function-sink (lambda (d) (send-function! c d))]
                 [current-function-caller (function-caller c)]
                 [current-function-checker (function-checker c)]
                 [current-hook-definition-sink (lambda (d) (send-hook-definition! c d))]
                 [current-service-provision-sink (lambda (d) (send-service-provision! c d))]
                 [current-hook-runner (hook-runner c)]
                 [current-hook-checker (hook-checker c)]
                 [current-service-setter (service-setter c)]
                 [current-binding-sink
                  (lambda (layer key name [label #f]) (send-binding! c layer key name label))]
                 [current-label-sink (lambda (layer key label) (send-label! c layer key label))]
                 [current-message-sink (message-sink c)]
                 [current-core-backend (loading-core-backend c)]
                 [current-hook-sink (lambda (h) (client-add-hook-handler! c h))]
                 [current-unhook-sink (lambda (id) (client-remove-hook-handler! c id))]
                 [current-advice-sink (lambda (a) (send-advice! c a))]
                 [current-unadvice-sink (lambda (id) (send-unadvice! c id))]
                 [current-buffer-switcher (buffer-switcher c #f #f void)]
                 [current-process-backend (client-process-backend c)]
                 [current-access-refused-sink (access-refused-sink c)])
    (thunk)))

;; Block until the core has answered every registration sent so far (or the connection closed).
(define (client-wait-for-registrations! c)
  (define ps
    (call-with-semaphore (client-lock c)
                         (lambda ()
                           (begin0 (client-unacked c)
                             (set-client-unacked! c '())))))
  (for ([p (in-list ps)])
    (semaphore-wait (pending-sema p))
    (semaphore-post (pending-sema p))))

;; Send `ready`. It does not wait for outstanding registration replies: frames are ordered, so
;; the core has seen every registration before it sees `ready`, and a core that answers them
;; only afterwards still works.
(define (client-send-ready! c)
  (send-notification! c (ready-message)))

;; ---------------------------------------------------------------------------------------------
;; The protocol-backed buffer

;; A queue this large is flushed early so that a batch stays far below the frame limit.
(define max-queued-ops 2048)
(define max-queued-chars (* 1024 1024))

;; How much text a backend reads at once to answer `char-after` and short
;; `buffer-substring`s from (decision 0064).
(define cache-chunk 4096)

;; A `buffer-backend` for buffer `buffer`, with edits tagged with `invoke-id` (or #f).
;; Returns the backend, a `flush!` thunk and a `discard!` thunk.
;;
;; Edits are queued and sent as one `ops` batch before the next query that needs the core and
;; when `flush!` is called. A pending batch and the query that forced it go out in one write, so
;; together they cost one round trip. An invalid edit is therefore reported at the next flush,
;; not by the call that queued it; the core applies none of the batch.
;;
;; Point is known without asking (the invoke carries it) and is tracked through queued edits
;; with the core's rules; point-max is tracked the same way once it has been queried. Both are
;; forgotten when a batch is rejected. This assumes that nothing else edits the buffer while
;; the command runs, which holds until the command overruns its deadline (section 9). To
;; notice when it does not hold, every batch names the revision the buffer had after the
;; command's previous batch (`initial-rev` for the first): if anything else has changed the
;; buffer since, the core refuses the batch with the error kind "stale" and the command
;; fails instead of editing text it has not seen.
;;
;; The fourth value is a `tree-backend` (api.rkt) whose edits share the queue. The fifth is
;; a `core-backend`: commands run by name and buffers made. Before a command is run for
;; this one the queue is flushed, so the command sees this command's edits. The reply
;; carries the buffer's new revision, which the next batch names as its base, and, from a
;; core that knows `positions`, its point and point-max after the command, which are kept;
;; from an older core, or when the command ran in another buffer or opened a prompt, they
;; are asked for again. The text read before is kept when the revision did not change.
(define (make-protocol-backend c buffer invoke-id [initial-point #f]
                               #:point-max [initial-point-max #f]
                               #:rev [initial-rev #f]
                               #:focus [focus buffer])
  (define queue '()) ; newest first
  ;; The package whose code queued what is in `queue` (principals R57): one batch is one
  ;; package's, so a function of another package that edits sends what is queued first.
  (define queue-package #f)
  (define queued-ops 0)
  (define queued-chars 0)
  (define point initial-point)
  (define point-max initial-point-max)
  (define rev initial-rev)
  ;; The nodes created by the batch flushed last.
  (define created '())
  ;; A piece of the buffer's text read before, from `cache-lo`, kept up to date through the
  ;; edits made here (decision 0064): `char-after` and short `buffer-substring`s inside it
  ;; are answered without asking. Forgotten whenever point is.
  (define cache-lo 0)
  (define cache #f)
  (define (forget-cache!) (set! cache #f))
  (define (cached? start end)
    (and cache (<= cache-lo start) (<= end (+ cache-lo (string-length cache)))))
  (define (cache-insert! pos text)
    (when cache
      (define hi (+ cache-lo (string-length cache)))
      (cond
        [(< pos cache-lo) (set! cache-lo (+ cache-lo (string-length text)))]
        [(<= pos hi)
         (define i (- pos cache-lo))
         (set! cache (string-append (substring cache 0 i) text (substring cache i)))
         (when (> (string-length cache) (* 4 cache-chunk)) (forget-cache!))]
        [else (void)])))
  (define (cache-delete! start end)
    (when cache
      (define hi (+ cache-lo (string-length cache)))
      (cond
        [(<= end cache-lo) (set! cache-lo (- cache-lo (- end start)))]
        [(>= start hi) (void)]
        [(and (<= cache-lo start) (<= end hi))
         (set! cache (string-append (substring cache 0 (- start cache-lo))
                                    (substring cache (- end cache-lo))))]
        [else (forget-cache!)])))

  (define (take-queue!)
    (begin0 (reverse queue)
      (set! queue '())
      (set! queue-package #f)
      (set! queued-ops 0)
      (set! queued-chars 0)))

  (define (ops-builder ops package)
    (define base rev)
    (lambda (id) (ops-message id invoke-id buffer ops #:base base #:package package)))

  (define (ops-result! r)
    (cond
      [(reply-ok? r)
       (define v (reply-value r))
       (set! rev (ops-reply-rev v))
       (set! created (ops-reply-nodes v))]
      [else
       (set! point #f)
       (set! point-max #f)
       (set! rev #f)
       (forget-cache!)])
    (reply->value r))

  ;; With `forget?`, what is known of the buffer is forgotten after: something else (a
  ;; `with-current-buffer` of it) may edit it before this backend is used again.
  (define (flush! [forget? #f])
    (unless (null? queue)
      (define package queue-package)
      (define ops (take-queue!))
      (ops-result! (await-reply (car (send-requests! c (list (ops-builder ops package)))))))
    (when forget?
      (set! point #f)
      (set! point-max #f)
      (set! rev #f)
      (forget-cache!))
    (void))

  (define (discard!)
    (take-queue!)
    (forget-cache!)
    (void))

  (define (query get)
    ;; The invoke that reads names whose read it is: the core answers it for that
    ;; invoke's principal, and the sandbox's unnamed reads for `(unknown)`
    ;; (spec/security/principals.md#R54).
    ;; Its package too (principals R57): the code that reads, not the invoke, says whose
    ;; read it is when that is not the owner's (a guarded hook function, a thread).
    (define invoke (or (current-invoke-id) invoke-id))
    (define package (binding-package))
    (define ask (lambda (id) (query-message id buffer get #:invoke invoke #:package package)))
    (cond
      [(null? queue) (reply->value (await-reply (car (send-requests! c (list ask)))))]
      [else
       (define queued-by queue-package)
       (define ops (take-queue!))
       (define ps (send-requests! c (list (ops-builder ops queued-by) ask)))
       (define ops-reply (await-reply (car ps)))
       (define query-reply (await-reply (cadr ps)))
       (ops-result! ops-reply)
       (reply->value query-reply)]))

  (define (enqueue! op chars)
    (define package (binding-package))
    (unless (or (null? queue) (equal? package queue-package))
      (flush!))
    (set! queue-package package)
    (set! queue (cons op queue))
    (set! queued-ops (add1 queued-ops))
    (set! queued-chars (+ queued-chars chars))
    (when (or (>= queued-ops max-queued-ops) (>= queued-chars max-queued-chars))
      (flush!)))

  (define (expect pred what v)
    (unless (pred v) (raise-edom-error "bad-message" "the core answered ~e where ~a was expected" v what))
    v)

  (define backend
    (buffer-backend
     ;; insert!
     (lambda (pos text)
       (define n (string-length text))
       (when (and point (<= pos point)) (set! point (+ point n)))
       (when point-max (set! point-max (+ point-max n)))
       (cache-insert! pos text)
       (enqueue! (op-insert pos text) n)
       (void))
     ;; delete!
     (lambda (start end)
       (unless (<= start end) (raise-argument-error 'delete! "start <= end" start))
       (define n (- end start))
       (when point
         (cond [(>= point end) (set! point (- point n))]
               [(> point start) (set! point start)]))
       (when point-max (set! point-max (max 0 (- point-max n))))
       (cache-delete! start end)
       (enqueue! (op-delete start end) 0)
       (void))
     ;; substring
     (lambda (start end)
       (unless (<= start end) (raise-argument-error 'substring "start <= end" start))
       (cond
         [(cached? start end) (substring cache (- start cache-lo) (- end cache-lo))]
         [(and (<= (- end start) cache-chunk) (fill-cache! start end))
          (substring cache (- start cache-lo) (- end cache-lo))]
         ;; Long, or past the end: the core answers (and says what is wrong).
         [else (expect string? "a string" (query `(buffer-substring ,start ,end)))]))
     ;; point
     (lambda ()
       (unless point
         (set! point (expect exact-nonnegative-integer? "a position" (query '(point)))))
       point)
     ;; set-point!
     (lambda (pos)
       (set! point pos)
       (if (and (pair? queue) (eq? (car (car queue)) 'set-point))
           (set! queue (cons (op-set-point pos) (cdr queue)))
           (enqueue! (op-set-point pos) 0))
       (void))
     ;; point-max
     (lambda ()
       (unless point-max
         (set! point-max (expect exact-nonnegative-integer? "a position" (query '(point-max)))))
       point-max)
     ;; char-after
     (lambda (pos)
       (cond
         [(cached? pos (add1 pos)) (string-ref cache (- pos cache-lo))]
         [(fill-cache! pos (add1 pos)) (string-ref cache (- pos cache-lo))]
         ;; At or past the end: the core answers (nil, or what is wrong).
         [else
          (define v (query `(char-after ,pos)))
          (cond
            [(null? v) #f]
            [(and (exact-nonnegative-integer? v)
                  (or (< v #xD800) (<= #xE000 v #x10FFFF)))
             (integer->char v)]
            [else (expect (lambda (_) #f) "a character" v)])]))))

  ;; Read the piece of text around START..END into the cache: one round trip, two the first
  ;; time (point-max, to know where the text ends). A piece reaches a little before START, for
  ;; scans backward, and well after it. The reply carries the batch queued before it, so a
  ;; rejected edit still surfaces at the next read the cache cannot answer.
  ;; Returns whether START..END is in the cache after: not when it reaches past the text's
  ;; end, which the core is left to answer.
  (define (fill-cache! start end)
    (define limit (backend-point-max))
    (and (< start limit)
         (<= end limit)
         (let* ([lo (max 0 (- start (quotient cache-chunk 8)))]
                [hi (min limit (max end (+ lo cache-chunk)))])
           (set! cache (expect string? "a string" (query `(buffer-substring ,lo ,hi))))
           (set! cache-lo lo)
           (cached? start end))))
  (define (backend-point-max) ((buffer-backend-point-max backend)))

  (define tree
    (tree-backend
     ;; query
     (lambda (get) (query get))
     ;; op!: the page, and with it the buffer's text and point, may change under a tree edit.
     (lambda (op)
       (set! point #f)
       (set! point-max #f)
       (forget-cache!)
       (enqueue! op 0)
       (void))
     ;; insert!
     (lambda (parent index content)
       (set! point #f)
       (set! point-max #f)
       (forget-cache!)
       (enqueue! (op-insert-node parent index content) 0)
       (flush!)
       (when (null? created)
         (raise-edom-error "bad-message" "the core did not name the node it inserted"))
       (car (reverse created)))
     buffer
     focus))

  ;; The buffer `run-command` names when it is given none.
  (define where buffer)

  (define (rev-now)
    (with-handlers ([exn:fail:edom? (lambda (e) #f)])
      (define v (query '(rev)))
      (and (exact-nonnegative-integer? v) v)))

  (define core
    (core-backend
     ;; run-command
     (lambda (name args prefix-arg in)
       (unless invoke-id
         (raise-edom-error "not-running" "run-command: no command is being run"))
       (flush!)
       (define target (or in where))
       (define rev-before rev)
       (define cache-before cache)
       (set! point #f)
       (set! point-max #f)
       (forget-cache!)
       (define v
         (with-handlers ([exn:fail:edom? (lambda (e)
                                            ;; It may have edited before it failed.
                                            (set! rev (rev-now))
                                            (raise e))])
           (run-command-request! c invoke-id target name args prefix-arg)))
       ;; (REV PROMPT VALUE) from a version 26 core: the command's value (decision 0184);
       ;; (REV PROMPT POINT POINT-MAX [VALUE]) from a core that knows `positions`.
       (define n (if (list? v) (length v) 0))
       (define value (case n [(3) (caddr v)] [(5) (list-ref v 4)] [else '()]))
       (define v4 (if (memv n '(3 5)) (reverse (cdr (reverse v))) v))
       (unless (and (list? v)
                    (memv (length v4) '(2 4))
                    (or (null? (car v4)) (exact-nonnegative-integer? (car v4)))
                    (boolean? (cadr v4))
                    (or (= (length v4) 2)
                        (and (exact-nonnegative-integer? (caddr v4))
                             (exact-nonnegative-integer? (cadddr v4))
                             (<= (caddr v4) (cadddr v4)))
                        (and (null? (caddr v4)) (null? (cadddr v4)))))
         (raise-edom-error "bad-message" "the core answered ~e to run-command" v))
       (set! rev (cond
                   [(not (eqv? target buffer)) (rev-now)]
                   [(null? (car v4)) #f]
                   [else (car v4)]))
       ;; Where point and the end are now, when the reply says and nothing can have moved
       ;; them since: the command ran here, opened no prompt (the owner's to answer, in the
       ;; minibuffer) and left the buffer in place. The text read before still holds when
       ;; no transaction was applied to the buffer (every one, a move of point included,
       ;; makes a new revision).
       (when (and (= (length v4) 4)
                  (eqv? target buffer)
                  (not (cadr v4))
                  (exact-nonnegative-integer? (car v4))
                  (exact-nonnegative-integer? (caddr v4)))
         (set! point (caddr v4))
         (set! point-max (cadddr v4))
         (when (and cache-before (eqv? rev-before (car v4)))
           (set! cache cache-before)))
       ;; The command's value (model R9); nil from a core before version 26.
       value)
     ;; create-buffer
     (lambda (name text show?)
       (define v
         (reply->value
          (await-reply
           (car (send-requests!
                 c
                 (list (lambda (id) (create-buffer-message id invoke-id name text show?
                                                           (binding-package)))))))))
       (unless (and (list? v)
                    (= (length v) 2)
                    (exact-nonnegative-integer? (car v))
                    (string? (cadr v)))
         (raise-edom-error "bad-message" "the core answered ~e to create-buffer" v))
       (when show?
         ;; Another buffer is in the window now; ask before trusting where point is.
         (set! point #f)
         (set! point-max #f)
         (forget-cache!))
       (cons (car v) (cadr v)))
     ;; command-buffer
     (lambda () where)
     ;; set-command-buffer!
     (lambda (id) (set! where id) (void))))

  (values backend flush! discard! tree core))

;; `with-current-buffer` (api.rkt's `current-buffer-switcher`) for code running with
;; buffer `own` (or none) through a backend whose `flush!` is `own-flush!`: another buffer is
;; read and edited through a backend of its own, its edits tagged with `invoke-id` so that
;; within a command they join its undo step. Within a command (or a hook's run) the commands
;; it runs run there too, with that buffer current (decision 0122), as Emacs's do. The own
;; backend's edits are sent first, and what it knows of its buffer is forgotten after.
(define ((buffer-switcher c invoke-id own own-flush!) buffer thunk)
  (cond
    [(eqv? buffer own) (thunk)]
    [else
     (own-flush!)
     (define-values (backend flush! discard! tree core) (make-protocol-backend c buffer invoke-id))
     (begin0
       (parameterize ([current-buffer-backend backend]
                      [current-tree-backend tree]
                      [current-core-backend (if invoke-id core (current-core-backend))]
                      [current-backend-flush flush!]
                      [current-buffer-switcher (buffer-switcher c invoke-id buffer flush!)])
         (with-handlers ([(lambda (e) #t) (lambda (e) (discard!) (raise e))])
           (begin0 (thunk) (flush!))))
       (own-flush! #t))]))

;; ---------------------------------------------------------------------------------------------
;; The invoke loop

;; A hook's function as the runtime keeps it: its event, how to call it, its name, and
;; whether it runs after the hook's other functions (a minor mode's `:after-hook`).
(struct hook-handler (event call name last?))

;; Register the hook entry `h` (api.rkt): its procedure runs as the package that added it
;; when the core sends its event to it (protocol 11's `subscribe` with a handler id), in the
;; run of the hook (protocol 16, decision 0121). A command named in a hook (`'jinx-mode`) is
;; run as one (`hook-command-caller`). A core that does not know the event refuses, which
;; `register!` reports.
(define (client-add-hook-handler! c h)
  (define package (hook-entry-package h))
  (define proc (hook-entry-proc h))
  (define callable (if (procedure? proc) proc (hook-command-caller proc)))
  ;; Its name is the package's to say: asked as the package (SEC-0081).
  (define name
    (let ([n (call-as-package
              package
              (lambda ()
                (define n (if (procedure? proc) (object-name proc) proc))
                (and n (string->immutable-string (format "~a" n)))))])
      (and (string? n) n)))
  ;; It runs later in the chain it was added in (principals R66): a timer is one.
  (define chain (current-chain))
  (hash-set! (client-hooks c) (hook-entry-id h)
             (hook-handler (hook-entry-event h)
                           (lambda args
                             (call-in-chain
                              chain
                              (lambda ()
                                (call-as-package
                                 package (lambda () (call-with-hook-args callable args))))))
                           name
                           (after-hook-procedure? proc)))
  (register! c (format "add-hook ~s" (hook-entry-event h))
             (lambda (id)
               (subscribe-message id (hook-entry-event h) (hook-entry-id h)
                                  name package (hook-entry-buffer h)))
             #:at (hook-entry-at h))
  (void))

;; `remove-hook`: the core stops sending the event to handler `id`.
(define (client-remove-hook-handler! c id)
  (hash-remove! (client-hooks c) id)
  (register! c (format "remove-hook ~a" id) (lambda (rid) (unsubscribe-message rid id)))
  (void))

;; Call `proc` with the event's arguments, or with none when it takes none.
(define (call-with-hook-args proc args)
  (if (procedure-arity-includes? proc (length args))
      (apply proc args)
      (proc)))

;; ---------------------------------------------------------------------------------------------
;; Processes (protocol version 4)

(define (request! c build)
  (reply->value (await-reply (car (send-requests! c (list build))))))

;; The `process-backend` of api.rkt for this connection. A process started while a command
;; runs is started for that command's invoke (the core holds it to the command's effect
;; class) and its callbacks run in that command's buffer unless another is named.
(define (client-process-backend c)
  (process-backend
   ;; start
   (lambda (program args dir env on-output on-exit buffer)
     (define inv (current-invoke))
     (define id
       (request! c (lambda (rid)
                     (process-start-message rid (and inv (invoke-id inv)) program args dir env
                                            (current-package)))))
     (unless (exact-nonnegative-integer? id)
       (raise-edom-error "bad-message" "the core answered ~e to process-start" id))
     ;; Output for it can only be run by this thread, after this returns: no race.
     (hash-set! (client-processes c) id
                (proc-handlers on-output on-exit (or buffer (and inv (invoke-buffer inv)))
                               (current-package) (current-chain)))
     id)
   ;; send
   (lambda (id text)
     (check-own-process! c 'process-send id)
     (request! c (lambda (rid) (process-send-message rid id text
                                                     #:invoke (current-invoke-id)
                                                     #:package (binding-package))))
     (void))
   ;; close
   (lambda (id)
     (check-own-process! c 'process-close-input id)
     (request! c (lambda (rid) (process-close-message rid id
                                                      #:invoke (current-invoke-id)
                                                      #:package (binding-package))))
     (void))
   ;; kill
   (lambda (id)
     (check-own-process! c 'process-kill id)
     (request! c (lambda (rid) (process-kill-message rid id
                                                     #:invoke (current-invoke-id)
                                                     #:package (binding-package))))
     (void))))

;; A guarded principal (a package, remote control's `eval`) writes to, closes and kills only
;; the processes it started; the owner's code any of this runtime's (processes.md R76). The
;; core checks again.
(define (check-own-process! c who id)
  (define p (current-package))
  (when (package-guarded? p)
    (define h (hash-ref (client-processes c) id #f))
    (unless (and h (equal? (proc-handlers-package h) p))
      (raise-edom-error "unknown-process" "~a: no process ~a of ~a is running" who id p))))

;; The ids of the processes started here that have not been reported ended.
(define (client-processes-running c) (hash-keys (client-processes c)))

;; Run the callback a process event is for, in the process's buffer when it has one. The
;; callback's edits are sent when it returns, as one batch outside any invoke.
(define (run-process-event! c event)
  (parameterize ([current-process-backend (client-process-backend c)])
    (run-process-event/backend! c event)))

(define (run-process-event/backend! c event)
  (define process (if (process-output? event) (process-output-process event) (process-exit-process event)))
  (define handlers (hash-ref (client-processes c) process #f))
  (when (process-exit? event) (hash-remove! (client-processes c) process))
  (define callback
    (and handlers
         (if (process-output? event)
             (let ([f (proc-handlers-on-output handlers)])
               (and f (lambda () (f (process-output-stream event) (process-output-data event)))))
             (let ([f (proc-handlers-on-exit handlers)])
               (and f (lambda () (f (process-exit-code event))))))))
  (when callback
    (define package (proc-handlers-package handlers))
    (define chain (proc-handlers-chain handlers))
    (define (as-package thunk)
      (lambda () (call-in-chain chain (lambda () (call-as-package package thunk)))))
    (set! callback (as-package callback))
    (with-handlers ([not-break?
                     (lambda (v)
                       (eprintf "edom: callback of process ~a failed: ~a\n" process (error-text v)))])
      (define buffer (proc-handlers-buffer handlers))
      (cond
        [buffer
         (define-values (backend flush! discard! tree _core)
           (make-protocol-backend c buffer #f))
         (parameterize ([current-buffer-backend backend]
                        [current-tree-backend tree]
                        ;; A prompt in the callback sends its edits first (decision 0094).
                        [current-backend-flush flush!]
                        [current-buffer-switcher (buffer-switcher c #f buffer flush!)])
           (with-handlers ([not-break? (lambda (v) (discard!) (raise v))])
             (callback)
             (flush!)))]
        [else (callback)]))))

;; ---------------------------------------------------------------------------------------------
;; Cancelling

;; The core asked that invoke `id` be stopped. If it is running, break its thread: the
;; command stops at its next safe point and answers `done` with the kind "cancelled". If it
;; has not started, remember the id so that it never does. Runs on the reader thread.
(define (request-cancel! c id)
  (call-with-semaphore
   (client-lock c)
   (lambda ()
     (cond
       [(eqv? (client-running-id c) id)
        (set-client-break-sent! c id)
        (break-thread (client-runner c))]
       [else (set-client-cancelled! c (cons id (client-cancelled c)))]))))

;; Whether invoke `id` was cancelled before it started. Ids only grow, so older entries are
;; of invokes that are over and are dropped.
(define (take-cancelled! c id)
  (call-with-semaphore
   (client-lock c)
   (lambda ()
     (begin0 (and (memv id (client-cancelled c)) #t)
       (set-client-cancelled! c (filter (lambda (other) (> other id)) (client-cancelled c)))))))

(define (set-running! c id)
  (call-with-semaphore
   (client-lock c)
   (lambda ()
     (set-client-runner! c (and id (current-thread)))
     (set-client-running-id! c id))))

(define (not-break? v) (not (exn:break? v)))

(define (error-kind v) (if (exn:fail:edom? v) (exn:fail:edom-kind v) "lisp-error"))
(define (error-text v) (raised-text v))

;; Run one invoke and answer it with exactly one `done`.
;;
;; On success the queued edits are flushed first; if the core rejects that batch the invoke
;; fails with the core's error. When the command raises, edits still queued are dropped:
;; nothing more is sent for this invoke except `done (error kind message)`. Batches the core
;; already applied stay applied (protocol section 7, `done`).
;;
;; A `cancel` for the invoke breaks this thread while the command's body runs. Breaks are
;; off everywhere else here, so a cancel that arrives as the command finishes cannot stop
;; the bookkeeping or the next command.
(define (run-invoke! c inv [waited? #f])
  (parameterize-break #f
    (define id (invoke-id inv))
    (define (fresh v) (and (not waited?) v))
    (call-with-semaphore
     (client-lock c)
     (lambda () (set-client-waiting! c (max 0 (sub1 (client-waiting c))))))
    (cond
      [(take-cancelled! c id)
       (send-done! c id (cons "cancelled" "the command was cancelled before it started"))]
      [else
       (define-values (failure _broke value)
         (run-command-body! c inv fresh (lambda () (set-running! c id))))
       (set-running! c #f)
       ;; A break sent just as the body returned is still pending: take it here.
       (when (eqv? (client-break-sent c) id)
         (with-handlers ([exn:break? void])
           (parameterize-break #t (sleep 0))))
       (send-done! c id failure value)])))

;; Run the command `inv` names against a backend of its own, or the function it names (protocol
;; 26). Returns how it failed, as (kind . message) or #f, the break that stopped it or #f, and
;; its value as the wire carries it (nil when it failed). Called with breaks off; they are
;; on while the command's body runs, after `before-body` has been called.
(define (run-command-body! c inv fresh before-body)
  (define id (invoke-id inv))
  (define value '())
  (define-values (backend flush! discard! tree core)
    (make-protocol-backend c (invoke-buffer inv) id (fresh (invoke-point inv))
                           #:point-max (fresh (invoke-point-max inv))
                           #:rev (fresh (invoke-rev inv))
                           #:focus (invoke-focus inv)))
  (define broke #f)
  (define failure
    (with-handlers ([exn:break? (lambda (e)
                                  (discard!)
                                  (set! broke e)
                                  (cons "cancelled" "the command was cancelled"))]
                    [not-break? (lambda (v)
                                  (discard!)
                                  (cons (error-kind v) (error-text v)))])
      (define name (invoke-command inv))
      (define function? (invoke-calls-function? inv))
      ;; A function of the registry this runtime defined (protocol 26): it runs as the
      ;; package that defined it, its value goes back with `done`.
      (define fun (and function? (lookup-function-definition name)))
      (define cmd (and (not function?) (lookup-command name)))
      ;; The advice the core names (protocol 13, decision 0060), outermost first.
      (define advice (filter values (map advice-entry-by-id (invoke-advice inv))))
      (when (and function? (not fun))
        (raise-edom-error "unknown-function"
                           "no function named ~s is defined in the Lisp runtime"
                           name))
      (unless (or function? cmd (pair? advice))
        (raise-edom-error "unknown-command"
                           "no command named ~s is defined in the Lisp runtime"
                           name))
      ;; The command as it is defined, with ARGS as its arguments: a Lisp command's body, as
      ;; the package that defined it (with its guard if it has one, SEC-0070); a native one
      ;; through the core, without its advice.
      (define (original . args)
        (cond
          [fun
           (call-as-package (function-definition-package fun)
                            (lambda () (apply (function-definition-proc fun) args)))]
          [cmd
           (parameterize ([current-invoke-context (invoke-context (invoke-prefix-arg inv) args)])
             (call-as-package (command-package name) (command-proc cmd)))]
          [else
           ;; A native command's value is #t: it ran (it raises if it failed), for the
           ;; combinators that look at the value (decision 0077).
           (apply run-command name #:prefix-arg (invoke-prefix-arg inv) #:original? #t args)
           #t]))
      (before-body)
      (parameterize-break #t
        (parameterize ([current-buffer-backend backend]
                       [current-tree-backend tree]
                       [current-core-backend core]
                       [current-backend-flush flush!]
                       [current-minibuffer-reader
                        (lambda (prompt initial candidates require-match? history category kind
                                 [dir #f] [default #f])
                          (read-from-minibuffer-request! c id prompt initial candidates
                                                         require-match? history category kind
                                                         dir default))]
                       [current-buffer-switcher (buffer-switcher c id (invoke-buffer inv) flush!)]
                       [current-process-backend (client-process-backend c)]
                       [current-invoke-context
                        (invoke-context (invoke-prefix-arg inv) (invoke-args inv))]
                       [current-invoke inv]
                       [current-chain (merge-chain (current-chain) (invoke-chain inv))])
          (define result
            (apply (if (null? advice) original (combine-advice advice original))
                   (invoke-args inv)))
          ;; A function's value must cross; a command's is nil when it cannot (R9).
          (set! value (lisp->wire-value result #:strict? function?)))
        (flush!))
      #f))
  (values failure broke (if failure '() value)))

;; Run an invoke that serves a `run-command` of the command now running, inside that
;; command's wait for the reply, and answer it with `done`. The values the invoke carries
;; are current: the outer command flushed its edits before it asked. A cancel is for the
;; command a key ran (the core knows no other), so a break that stops this command goes on
;; to stop the one that asked for it, once this one has answered.
(define (run-nested-invoke! c inv)
  (define-values (failure broke value) (run-command-body! c inv values void))
  (send-done! c (invoke-id inv) failure value)
  (when broke (raise broke)))

;; Exactly one `done` (runtime R69): one that cannot be written for any reason but a closed
;; connection (a message no frame holds) is replaced by one that says so.
(define (send-done! c id failure [value '()])
  (with-handlers ([exn:fail:edom? void]) ; the connection closed; nobody is left to tell
    (with-handlers ([(lambda (e) (and (exn:fail? e) (not (exn:fail:edom? e))))
                     (lambda (_)
                       (send-notification!
                        c (done-error-message id "lisp-error"
                                              "the command's error could not be sent")))])
      (send-notification! c
                          (if failure
                              (done-error-message id (car failure) (cdr failure))
                              (done-ok-message id value))))))

;; Run the handlers an event is for: those it names (protocol 11), in the order it names
;; them (a buffer's own first, then the global ones, each first added first), a minor mode's
;; `:after-hook` last; or, from an older core, every handler of `after-change-functions`.
;; From a version 16 core the event names the invoke its functions run as and their buffer
;; (decision 0121): they run as a command's body does, with that buffer current.
(define (run-hook! c h)
  (define-values (event ids args run place)
    (if (named-hook? h)
        (values (named-hook-event h) (named-hook-handlers h) (named-hook-args h) (named-hook-run h)
                (named-hook-place h))
        (values (hook-event h)
                (or (hook-handlers h)
                    (if (member (hook-event h) '("after-change" "after-change-functions"))
                        (sort (for/list ([(id e) (in-hash (client-hooks c))]
                                         #:when (equal? (hook-handler-event e)
                                                        "after-change-functions"))
                                id)
                              <)
                        '()))
                (list h)
                (hook-run h)
                (hook-place h))))
  (define handlers
    (let ([found (filter values (for/list ([id (in-list ids)]) (hash-ref (client-hooks c) id #f)))])
      (append (filter (lambda (hh) (not (hook-handler-last? hh))) found)
              (filter hook-handler-last? found))))
  (define (call-each ok! failed!)
    (for ([hh (in-list handlers)])
      (with-handlers ([not-break? (lambda (v) (failed!) (hook-function-failed c event hh v))])
        (apply (hook-handler-call hh) args)
        (ok!))))
  (if run
      (run-hook-functions! c event (car run) (cdr run) call-each place)
      (call-each void void)))

;; A hook's function failed: *Messages* and the echo area say so, as Emacs's "Error in
;; post-command-hook (f): ...". The owner leaving its prompt (C-g) ends the function and is
;; not a failure, as in Emacs.
(define (hook-function-failed c event hh v)
  (unless (equal? (error-kind v) "quit")
    (define text (format "Error in ~a (~a): ~a" event (or (hook-handler-name hh) "a function")
                         (error-text v)))
    (with-handlers ([exn:fail? (lambda (e) (eprintf "edom: ~a\n" text))])
      (send-notification! c (message-message text)))))

;; Run a hook's functions (`call-each`, given what to do after each) as the invoke `id` the
;; core made for this run of the hook (protocol 16, decision 0121), with `buffer` current: as
;; a command's body runs, so they read and edit the buffer (their edits one undo step of
;; their own), run commands (`run-command`, `setq-local`, a mode turned on) there, make
;; buffers and ask the owner, held to the class the core gives the run. Each function's
;; edits are sent when it returns; one that fails has its queued edits dropped and the
;; others run. The run answers `done` once all have run, or when a `cancel` stops it.
;; `place` is #f, or (POINT POINT-MAX REV) of `buffer` as the core sent them with the hook:
;; then point and point-max are known without asking, and the first batch names REV as its
;; base, so that it is refused as stale if the buffer changed since.
(define (run-hook-functions! c event id buffer call-each [place #f])
  ;; A run cancelled while it was still queued never starts (protocol section 6, `cancel`).
  (if (parameterize-break #f (take-cancelled! c id))
      (send-done! c id (cons "cancelled" "the hook's functions were cancelled before they ran"))
      (run-hook-functions-now! c event id buffer call-each place)))

(define (run-hook-functions-now! c event id buffer call-each place)
  (define inv (invoke id event '() buffer 0 #f 0 0 0 buffer #f '()))
  (define-values (backend flush! discard! tree core)
    (if place
        (make-protocol-backend c buffer id (car place)
                               #:point-max (cadr place) #:rev (caddr place))
        (make-protocol-backend c buffer id)))
  (define failure
    (parameterize-break #f
      (set-running! c id)
      (begin0
        (with-handlers ([exn:break? (lambda (e)
                                      (discard!)
                                      (cons "cancelled" "the hook's functions were cancelled"))]
                        [not-break? (lambda (v)
                                      (discard!)
                                      (cons (error-kind v) (error-text v)))])
          (parameterize-break #t
            (parameterize ([current-buffer-backend backend]
                           [current-tree-backend tree]
                           [current-core-backend core]
                           [current-backend-flush flush!]
                           [current-minibuffer-reader
                            (lambda (prompt initial candidates require-match? history category kind
                                     [dir #f] [default #f])
                              (read-from-minibuffer-request! c id prompt initial candidates
                                                             require-match? history category kind
                                                             dir default))]
                           [current-buffer-switcher (buffer-switcher c id buffer flush!)]
                           [current-process-backend (client-process-backend c)]
                           [current-invoke-context (invoke-context #f '())]
                           [current-invoke inv])
              (call-each (lambda () (flush!)) discard!)))
          #f)
        (set-running! c #f)
        ;; A break sent just as the functions returned is still pending: take it here.
        (when (eqv? (client-break-sent c) id)
          (with-handlers ([exn:break? void])
            (parameterize-break #t (sleep 0)))))))
  (send-done! c id failure))


;; Load a package use-package fetched (protocol 13, decision 0065), between commands, and
;; say how it went. What it registers while it loads is sent as it is made, as for any
;; package; a failure leaves what it did before.
(define (run-load-package! c event)
  (define name (load-package-name event))
  (define failure
    (with-handlers ([not-break? (lambda (v) (error-text v))])
      ;; In the owner's runtime only a package the owner approved is sent, as his (R72).
      (load-store-package! name (load-package-dir event) (load-package-main event)
                           (load-package-files event) (load-package-grants event)
                           #:owner? (zero? (current-request-id-base)))
      #f))
  (when failure
    (eprintf "edom: package ~a failed to load: ~a\n" name failure))
  ;; Its #:config code, now that it has loaded (decision 0082). A config that fails is
  ;; said as the load's failure, so that the owner sees why (spec/packages-system R30, R114).
  (define config-failure (and (not failure) (run-configs-reporting name #f)))
  (with-handlers ([exn:fail:edom? void])
    (send-notification! c (cond
                            [failure (package-loaded-message name "load-failed" failure)]
                            [config-failure
                             (package-loaded-message name "config-failed" config-failure)]
                            [else (package-loaded-message name)]))))

;; Run NAME's kept #:config code; #f when it ran, else what to tell the owner. IN-SANDBOX?:
;; the package itself is in the other runtime, reached only through the core (R114).
(define (run-configs-reporting name in-sandbox?)
  (with-handlers ([not-break?
                   (lambda (v)
                     (define text
                       (format "#:config failed: ~a~a" (error-text v)
                               (if in-sandbox?
                                   (format " (~a runs in the sandbox; reach it with setopt, keymap-set or run-command)" name)
                                   "")))
                     (eprintf "edom: use-package ~a: ~a\n" name text)
                     text)])
    (run-package-configs! name)
    #f))

;; Serve invokes and hooks, one at a time in arrival order, until the connection closes.
;; Messages that arrive while a command runs wait in the queue.
(define (client-run c)
  (define event (queue-get! (client-events c)))
  (cond
    [(eq? event 'closed) (void)]
    [else
     (cond
       [(queued? event)
        (run-on-command-thread!
         c (lambda () (run-invoke! c (queued-invoke event) (queued-waited? event))))]
       [(resumed? event) (resume-command! c (resumed-turn event))]
       ;; Hook functions, callbacks and a package's load run on a thread of their own, so
       ;; that they may ask the owner something and wait (decision 0094).
       [(or (hook? event) (named-hook? event))
        (run-outside-command! c (lambda () (run-hook! c event)))]
       [(setting? event)
        (with-handlers ([not-break?
                         (lambda (v)
                           (eprintf "edom: setting ~a: ~a\n" (setting-name event) (error-text v)))])
          (setting-changed! (setting-name event) (setting-value event)))]
       [(or (process-output? event) (process-exit? event))
        (run-outside-command! c (lambda () (run-process-event! c event)))]
       [(load-package? event) (run-outside-command! c (lambda () (run-load-package! c event)))]
       ;; A package the sandbox loaded: the init files' #:config for it (SEC-0150).
       [(run-config? event)
        (run-outside-command!
         c
         (lambda ()
           (define name (run-config-name event))
           (define config-failure (run-configs-reporting name #t))
           ;; Now the package has loaded, as far as the core is to know, unless its config
           ;; failed: that is said, and it is not counted loaded (R114).
           (with-handlers ([exn:fail:edom? void])
             (send-notification! c (if config-failure
                                       (package-loaded-message name "config-failed" config-failure)
                                       (package-loaded-message name))))))]
       [(bad-invoke? event)
        (send-done! c (bad-invoke-id event) (cons "bad-message" (bad-invoke-message event)))])
     (client-run c)]))

;; ---------------------------------------------------------------------------------------------
;; GC monitor

;; The data Racket CS attaches to its GC log events. Times are in milliseconds.
(struct gc-info
  (mode pre-amount pre-admin-amount code-amount post-amount post-admin-amount
        start-process-time end-process-time start-time end-time)
  #:prefab)

;; Start a thread that sends one `gc-pause` per collection until the connection closes.
;; The pause is wall-clock time from the start to the end of the collection.
(define (client-start-gc-monitor! c)
  (define receiver (make-log-receiver (current-logger) 'debug 'GC))
  (define closed (semaphore-peek-evt (client-closed-sema c)))
  (thread
   (lambda ()
     (let loop ()
       (define event (sync receiver closed))
       (when (vector? event)
         (define info (vector-ref event 2))
         (define sent?
           (with-handlers ([exn:fail? (lambda (e) #f)])
             (when (gc-info? info)
               (define ms (- (gc-info-end-time info) (gc-info-start-time info)))
               (define us (max 0 (inexact->exact (round (* 1000 ms)))))
               (send-notification! c (gc-pause-message us (eq? (gc-info-mode info) 'major))))
             #t))
         (when sent? (loop)))))))
