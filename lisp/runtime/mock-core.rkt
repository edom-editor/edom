#lang racket/base
;; A mock core for tests: the other end of the protocol, in Racket.
;;
;; It performs the handshake, holds one string buffer (id 1) with the protocol's semantics,
;; answers `ops`, `query`, `define-command`, `bind-key`, `subscribe`, `run-command` and
;; `create-buffer`, sends `invoke`, `cancel` and `hook`, and collects `done` and `gc-pause`.
;; It is deliberately independent of client.rkt and decodes messages itself.
;;
;; `run-command` runs one of a few stand-in native commands (`mock-define-native!` adds
;; more), or, for a command the Lisp side defined, sends a nested `invoke` naming the
;; request and answers the request when that invoke is done. The effect classes, the invoke
;; and the current buffer are checked as the core checks them. Buffers made with
;; `create-buffer` have a name and can be shown and killed; they hold no text here.
;;
;; The buffer is text leaf 1 under `document` element 2 under the root, node 0, as in the
;; core. Tree operations edit a small node table; the text projection of a subtree is the
;; text of its leaves joined, with no line structure. A rendered page can be put under the
;; document with `mock-add-node!`; unlike the core, the mock does not then turn the
;; buffer's text into the page's projection.

(require racket/async-channel
         racket/list
         racket/match
         "wire.rkt")

(provide (protect-out make-connection
         start-mock-core
         mock?
         mock-text
         mock-point
         mock-rev
         mock-set-buffer!
         mock-add-node!
         mock-node
         mock-node-children
         mock-node-attrs
         mock-node-text
         mock-subscriptions
         mock-modes
         mock-cancel!
         mock-send-hook!
         mock-send-event!
         mock-messages
         mock-requests
         mock-commands
         mock-bindings
         mock-batches
         mock-gc-pauses
         mock-hello
         mock-wait-ready
         mock-ready?
         mock-invoke!
         mock-wait-done
         mock-run!
         mock-define-native!
         mock-without-positions!
         mock-ran
         mock-current
         mock-buffers
         mock-prompt?
         mock-reads
         mock-answer!
         mock-settings
         mock-set-setting!
         mock-send!
         mock-send-bytes!
         mock-close!
         mock-wait-closed))

(struct mock
  (in
   out
   lock
   [text #:mutable]
   [point #:mutable]
   [rev #:mutable]
   [messages #:mutable]    ; everything received, newest first
   [commands #:mutable]    ; (list name effect doc file line), newest first
   [bindings #:mutable]    ; (list layer key command), newest first
   [batches #:mutable]     ; (list invoke-id ops), applied batches, newest first
   [gc-pauses #:mutable]   ; (list us major?), newest first
   [hello #:mutable]
   [next-invoke #:mutable]
   ready-sema
   closed-sema
   dones
   protocol
   nodes                   ; id -> node; the buffer's own leaf (1) keeps its text in `text`
   [next-node #:mutable]
   [subscriptions #:mutable] ; event names, newest first
   natives                 ; command name -> (cons effect (m args prefix-arg -> any))
   live                    ; invoke id -> command name, for invokes not yet done
   nested                  ; invoke id -> (cons request-id parent-invoke-id)
   [ran #:mutable]         ; (list name args prefix-arg buffer) per native command run, newest first
   [current #:mutable]     ; the current buffer's id
   [buffers #:mutable]     ; (cons id name) of the buffers made with create-buffer, oldest first
   [prompt? #:mutable]     ; whether a prompt is open
   settings                ; name -> value, of the settings the Lisp defined (protocol 10)
   [modes #:mutable]))     ; the modes the Lisp defined, newest first (protocol 11)

;; `kind` is 'root, 'element or 'text. `attrs` is a list of (name value) lists.
(struct node (kind tag attrs parent children text) #:mutable #:transparent)

(define (fresh-nodes)
  (define nodes (make-hasheqv))
  (hash-set! nodes 0 (node 'root #f '() #f '(2) #f))
  (hash-set! nodes 2 (node 'element "document" '() 0 '(1) #f))
  (hash-set! nodes 1 (node 'text #f '() 2 '() #f))
  nodes)

;; Two connected port pairs: (values core-in core-out lisp-in lisp-out).
(define (make-connection)
  (define-values (core-in lisp-out) (make-pipe))
  (define-values (lisp-in core-out) (make-pipe))
  (values core-in core-out lisp-in lisp-out))

;; Start serving on `in`/`out`. `protocol` is the version the mock claims to speak: on a
;; mismatch with `hello` it answers with a welcome naming its own version and closes the
;; connection, as the real core does.
(define (start-mock-core in out #:text [text ""] #:point [point 0] #:protocol [protocol protocol-version])
  (define m
    (mock in out (make-semaphore 1) text point 0 '() '() '() '() '() #f 100
          (make-semaphore 0) (make-semaphore 0) (make-async-channel) protocol
          (fresh-nodes) 3 '()
          (make-hash) (make-hasheqv) (make-hasheqv) '() 1 '() #f (make-hash) '()))
  (install-natives! m)
  (thread (lambda () (serve m)))
  m)

;; Define a stand-in native command for `run-command`. `proc` takes the mock, the args and
;; the prefix argument (an integer or '()); it fails the command by returning
;; (cons kind message).
(define (mock-define-native! m name effect proc)
  (hash-set! (mock-natives m) name (cons effect proc)))

(define (install-natives! m)
  (define (count prefix) (if (null? prefix) 1 prefix))
  (define (bump!) (set-mock-rev! m (add1 (mock-rev m))))
  (mock-define-native! m "forward-char" 'local
    (lambda (m args prefix)
      (set-mock-point! m (max 0 (min (string-length (mock-text m)) (+ (mock-point m) (count prefix)))))
      (bump!)))
  (mock-define-native! m "newline" 'reversible
    (lambda (m args prefix)
      (define text (mock-text m))
      (define at (mock-point m))
      (define new (make-string (max 0 (count prefix)) #\newline))
      (set-mock-text! m (string-append (substring text 0 at) new (substring text at)))
      (set-mock-point! m (+ at (string-length new)))
      (bump!)))
  (mock-define-native! m "save-buffer" 'external void)
  (mock-define-native! m "web-focus" 'external void)
  (mock-define-native! m "switch-to-buffer" 'local
    (lambda (m args prefix)
      (match args
        ['() (set-mock-prompt?! m #t)]
        [(list (? exact-nonnegative-integer? id))
         (if (or (eqv? id 1) (assv id (mock-buffers m)))
             (set-mock-current! m id)
             (cons "unknown-buffer" (format "no buffer ~a" id)))]
        [_ (cons "bad-input" "switch-to-buffer takes a buffer id")])))
  (mock-define-native! m "kill-buffer" 'local
    (lambda (m args prefix)
      (match args
        [(list (? string? name))
         (define found (findf (lambda (b) (equal? (cdr b) name)) (mock-buffers m)))
         (cond
           [found
            (set-mock-buffers! m (remove found (mock-buffers m)))
            (when (eqv? (mock-current m) (car found)) (set-mock-current! m 1))]
           [else (cons "bad-input" (format "No buffer named ~a" name))])]
        [_ (cons "bad-input" "kill-buffer takes a name")]))))

(define effect-order '(pure local reversible external))
(define (effect-rank effect) (length (memq effect (reverse effect-order))))

;; The effect class of a command the Lisp side defined, or #f.
(define (lisp-effect m name)
  (define found (assoc name (mock-commands m)))
  (cond
    [found (cadr found)]
    ;; The run of a hook's functions is held to external (protocol 16, decision 0121).
    [(and (string? name) (regexp-match? #rx"^hook " name)) 'external]
    [else #f]))

;; The role the mock gives an element, or '().
(define (mock-role found)
  (define tag (node-tag found))
  (define given (assoc "role" (node-attrs found)))
  (cond [given (cadr given)]
        [(equal? tag "document") "document"]
        [(and (equal? tag "a") (assoc "href" (node-attrs found))) "link"]
        [(member tag '("h1" "h2" "h3" "h4" "h5" "h6")) "heading"]
        [(equal? tag "button") "button"]
        [else '()]))

(define (mock-set-buffer! m text point)
  (set-mock-text! m text)
  (set-mock-point! m point))

;; Add a subtree under `parent` outside any batch, for setting a test up. `content` is a
;; string or `(element "tag" (("attr" "value") ...) child ...)`. Returns the top node's id.
(define (mock-add-node! m parent content)
  (insert-content! m parent #f (node-content content)))

(define (mock-node m id) (hash-ref (mock-nodes m) id #f))
(define (mock-node-children m id) (node-children (mock-node m id)))
(define (mock-node-attrs m id) (node-attrs (mock-node m id)))
;; The text of the leaves at or below `id`, in order.
(define (mock-node-text m id)
  (define n (mock-node m id))
  (cond
    [(not n) ""]
    [(eqv? id 1) (mock-text m)]
    [(eq? (node-kind n) 'text) (node-text n)]
    [else (apply string-append (map (lambda (c) (mock-node-text m c)) (node-children n)))]))

;; Ask the Lisp side to stop invoke `id`.
;; Set a setting as `setopt` would in the core, and tell the runtime (protocol 10).
(define (mock-set-setting! m name value)
  (hash-set! (mock-settings m) name value)
  (mock-send! m `(setting (name ,name) (value ,value))))

(define (mock-cancel! m id) (mock-send! m `(cancel (id ,id))))

;; The named events the mock knows (protocol 11), besides `after-change`.
(define mock-events '("after-change-functions" "after-save-hook" "kill-buffer-hook"
                      "post-command-hook" "auto-fill-mode-hook"))

;; Send named event `event` to the handlers subscribed to it, with `args`. With `#:run
;; BUFFER` (protocol 16) the handlers run as an invoke of their own with BUFFER current,
;; whose id is returned; its `done` arrives as any invoke's.
;; With `#:place? #t` the event also says where point and the end of buffer 1 are, and its
;; revision, as a core that knows those fields does.
(define (mock-send-event! m event #:run [run #f] #:place? [place? #f] . args)
  (define handlers
    (for/list ([s (in-list (reverse (mock-subscriptions m)))]
               #:when (and (pair? s) (equal? (car s) event)))
      (cadr s)))
  (cond
    [run
     (define id (mock-next-invoke m))
     (set-mock-next-invoke! m (add1 id))
     (hash-set! (mock-live m) id (format "hook ~a" event))
     (mock-send! m `(hook (event ,event) (handlers ,@handlers) (args ,@args)
                          (invoke ,id) (buffer ,run)
                          ,@(if place?
                                `((point ,(mock-point m)) (point-max ,(string-length (mock-text m)))
                                  (rev ,(mock-rev m)))
                                '())))
     id]
    [else (mock-send! m `(hook (event ,event) (handlers ,@handlers) (args ,@args)))]))


;; Send an `after-change` hook for buffer 1 at its current revision.
(define (mock-send-hook! m #:source [source "user"] #:kind [kind 'edit] #:changes [changes 1]
                         #:tree [tree '()])
  (mock-send! m `(hook (event "after-change")
                       (txn (buffer 1) (rev ,(mock-rev m)) (source ,source) (kind ,kind)
                            (changes ,changes) (tree ,@tree)))))

(define (mock-send! m datum)
  (call-with-semaphore (mock-lock m) (lambda () (write-frame datum (mock-out m)))))

;; Send raw bytes, for tests of malformed frames.
(define (mock-send-bytes! m bytes)
  (call-with-semaphore (mock-lock m)
                       (lambda ()
                         (write-bytes bytes (mock-out m))
                         (flush-output (mock-out m)))))

(define (mock-close! m)
  (with-handlers ([exn:fail? void]) (close-output-port (mock-out m)))
  (with-handlers ([exn:fail? void]) (close-input-port (mock-in m))))

;; Wait until the Lisp side has closed its end (or the mock closed). Returns #f on timeout.
(define (mock-wait-closed m [timeout 10])
  (and (sync/timeout timeout (semaphore-peek-evt (mock-closed-sema m))) #t))

(define (mock-wait-ready m [timeout 10])
  (and (sync/timeout timeout (semaphore-peek-evt (mock-ready-sema m))) #t))

(define (mock-ready? m) (and (sync/timeout 0 (semaphore-peek-evt (mock-ready-sema m))) #t))

;; Send an invoke for `command` at the buffer's current point. Returns its id.
(define (mock-invoke! m command #:args [args '()] #:prefix-arg [prefix-arg '()] #:deadline-ms [deadline 4]
                      #:focus [focus 1])
  (define id (mock-next-invoke m))
  (set-mock-next-invoke! m (add1 id))
  (hash-set! (mock-live m) id command)
  (mock-send! m `(invoke (id ,id) (command ,command) (args ,args) (buffer 1) (point ,(mock-point m))
                         (point-max ,(string-length (mock-text m))) (rev ,(mock-rev m))
                         (focus ,focus) (prefix-arg ,prefix-arg) (deadline-ms ,deadline)))
  id)

;; The next `done`: (list id 'ok) or (list id 'error kind message). #f on timeout.
(define (mock-wait-done m [timeout 10])
  (sync/timeout timeout (mock-dones m)))

(define (mock-run! m command #:args [args '()] #:prefix-arg [prefix-arg '()])
  (define id (mock-invoke! m command #:args args #:prefix-arg prefix-arg))
  (define done (mock-wait-done m))
  (unless (and done (= (car done) id))
    (error 'mock-run! "expected done for invoke ~a, got ~e" id done))
  (cdr done))

;; The `ops` and `query` messages received, oldest first.
(define (mock-requests m)
  (filter (lambda (d) (memq (car d) '(ops query))) (reverse (mock-messages m))))

;; ---------------------------------------------------------------------------------------------
;; Serving

(define (serve m)
  (define datum
    (with-handlers ([exn:fail? (lambda (e) eof)])
      (read-frame (mock-in m))))
  (cond
    [(eof-object? datum) (semaphore-post (mock-closed-sema m))]
    [else
     (set-mock-messages! m (cons datum (mock-messages m)))
     (when (handle m datum) (serve m))]))

;; The prompts Lisp opened with `read-from-minibuffer` and the mock has not answered, per
;; mock: (id . message), oldest first (protocol 14, decision 0075).
(define mock-open-reads (make-weak-hasheq))
(define (mock-reads m) (hash-ref mock-open-reads m '()))

;; Answer the oldest open prompt (or the one with `id`) with `answer`, a string, or with
;; #f as the owner leaving it (the error kind "quit"). Returns the message it answered.
(define (mock-answer! m answer #:id [id #f])
  (define open (mock-reads m))
  (define r (if id (assv id open) (and (pair? open) (car open))))
  (unless r (error 'mock-answer! "no prompt is open"))
  (hash-set! mock-open-reads m (remq r open))
  (set-mock-prompt?! m #f)
  (if answer
      (reply-ok m (car r) answer)
      (reply-error m (car r) "quit" "Quit"))
  (cdr r))

;; The processes each mock runs: process id -> whether it still runs.
(define mock-processes (make-weak-hasheq))

;; The mocks that answer `run-command` as a core before `positions` did: (REV PROMPT) only.
(define mock-old-run-command (make-weak-hasheq))
(define (mock-without-positions! m) (hash-set! mock-old-run-command m #t))
;; The requests of a mock that asked for `positions`, by request id.
(define mock-positions-asked (make-weak-hasheq))

;; The reply to run-command request `id`: the buffer's revision (0 for another buffer)
;; and whether a prompt is open, and, when it asked for `positions`, buffer 1's point and
;; point-max; then, from a version 26 mock, the command's value (decision 0184).
(define (run-command-result m id buffer [value '()])
  (define asked (hash-ref! mock-positions-asked m make-hasheqv))
  (append (list (if (eqv? buffer 1) (mock-rev m) 0) (mock-prompt? m))
          (if (hash-ref asked id #f)
              (begin (hash-remove! asked id)
                     (if (eqv? buffer 1)
                         (list (mock-point m) (string-length (mock-text m)))
                         (list '() '())))
              '())
          (if (>= (mock-protocol m) 26) (list value) '())))

(define (reply-ok m id value) (mock-send! m `(reply (id ,id) (ok ,value))))
(define (reply-error m id kind message) (mock-send! m `(reply (id ,id) (error ,kind ,message))))

(define (field datum name)
  (for/first ([f (in-list (cdr datum))] #:when (and (pair? f) (eq? (car f) name)))
    (cdr f)))

(define (field1 datum name)
  (match (field datum name)
    [(list v) v]
    [_ #f]))

;; Handle one message. Returns #f to stop serving.
(define (handle m datum)
  (define id (field1 datum 'id))
  (case (car datum)
    [(hello)
     (set-mock-hello! m datum)
     (cond
       [(equal? (field1 datum 'protocol) (mock-protocol m))
        (mock-send! m `(welcome (protocol ,(mock-protocol m))))
        #t]
       [else
        (mock-send! m `(welcome (protocol ,(mock-protocol m))))
        (mock-close! m)
        (semaphore-post (mock-closed-sema m))
        #f])]
    [(ready) (semaphore-post (mock-ready-sema m)) #t]
    [(done)
     (hash-remove! (mock-live m) id)
     ;; Invokes that served a run-command of this one and were never answered: nobody
     ;; waits for them any more, and their requests are answered all the same.
     (for ([(inner serves) (in-hash (hash-copy (mock-nested m)))]
           #:when (eqv? (cdr serves) id))
       (hash-remove! (mock-nested m) inner)
       (hash-remove! (mock-live m) inner)
       (reply-error m (car serves) "cancelled" "the command that asked for this one is over"))
     (define serves (hash-ref (mock-nested m) id #f))
     (cond
       [serves
        ;; The invoke ran a command for a run-command: answer that request.
        (hash-remove! (mock-nested m) id)
        (if (field datum 'ok)
            (reply-ok m (car serves)
                      (run-command-result m (car serves) 1
                                          (match (field datum 'ok) [(list v) v] [_ '()])))
            (apply reply-error m (car serves) (field datum 'error)))]
       [else
        (async-channel-put (mock-dones m)
                           (cond
                             [(field datum 'ok) (list id 'ok)]
                             [else (list* id 'error (field datum 'error))]))])
     #t]
    [(run-command)
     (define invoke (field1 datum 'invoke))
     (define name (field1 datum 'command))
     (define args (or (field1 datum 'args) '()))
     (define prefix (let ([p (field datum 'prefix-arg)]) (if p (car p) '())))
     (define buffer (let ([b (field1 datum 'buffer)]) (if (or (not b) (null? b)) 1 b)))
     (define caller (hash-ref (mock-live m) invoke #f))
     (when (and (eq? (field1 datum 'positions) #t) (not (hash-ref mock-old-run-command m #f)))
       (hash-set! (hash-ref! mock-positions-asked m make-hasheqv) id #t))
     (define native (hash-ref (mock-natives m) name #f))
     (define effect (if native (car native) (lisp-effect m name)))
     (cond
       [(not caller)
        (reply-error m id "not-running" (format "run-command for invoke ~a, which is not running" invoke))]
       [(not effect) (reply-error m id "unknown-command" (format "no command ~a" name))]
       [(> (effect-rank effect) (effect-rank (or (lisp-effect m caller) 'pure)))
        (reply-error m id "effect-denied"
                     (format "~a is declared ~a and may not run ~a, which is ~a"
                             caller (lisp-effect m caller) name effect))]
       [(not (eqv? buffer (mock-current m)))
        (reply-error m id "not-current"
                     (format "~a was to run in buffer ~a, but the current buffer is ~a"
                             name buffer (mock-current m)))]
       [native
        (set-mock-ran! m (cons (list name args prefix buffer) (mock-ran m)))
        (match ((cdr native) m args prefix)
          [(cons (? string? kind) (? string? message)) (reply-error m id kind message)]
          [_ (reply-ok m id (run-command-result m id buffer))])]
       [else
        (define inner (mock-next-invoke m))
        (set-mock-next-invoke! m (add1 inner))
        (hash-set! (mock-live m) inner name)
        (hash-set! (mock-nested m) inner (cons id invoke))
        (mock-send! m `(invoke (id ,inner) (command ,name) (args ,args) (buffer 1)
                               (point ,(mock-point m))
                               (point-max ,(string-length (mock-text m))) (rev ,(mock-rev m))
                               (focus 1) (prefix-arg ,prefix) (deadline-ms 4) (request ,id)))])
     #t]
    [(process-start)
     ;; One program: "cat", which prints what it is sent and exits 0 when its input closes.
     (define invoke (let ([v (field1 datum 'invoke)]) (and v (not (null? v)) v)))
     (define caller (and invoke (hash-ref (mock-live m) invoke #f)))
     (define program (field1 datum 'program))
     (cond
       [(and invoke (not caller))
        (reply-error m id "not-running" (format "process-start for invoke ~a, which is not running" invoke))]
       [(and caller (not (eq? (lisp-effect m caller) 'external)))
        (reply-error m id "effect-denied"
                     (format "~a is declared ~a and may not run a program, which is external"
                             caller (lisp-effect m caller)))]
       [(not (equal? program "cat"))
        (reply-error m id "no-program" (format "Cannot run ~a: no such program" program))]
       [else
        (define procs (hash-ref! mock-processes m make-hasheqv))
        (define process (add1 (hash-count procs)))
        (hash-set! procs process #t)
        (reply-ok m id process)])
     #t]
    [(process-send process-close process-kill)
     (define process (field1 datum 'process))
     (define procs (hash-ref! mock-processes m make-hasheqv))
     (cond
       [(not (hash-ref procs process #f))
        (reply-error m id "unknown-process" (format "no process ~a of this runtime is running" process))]
       [else
        (reply-ok m id #t)
        (case (car datum)
          [(process-send)
           (mock-send! m `(process-output (process ,process) (stream stdout)
                                          (data ,(field1 datum 'data))))]
          [else
           (hash-set! procs process #f)
           (mock-send! m `(process-exit (process ,process)
                                        (code ,(if (eq? (car datum) (quote process-close)) 0 '()))))])])
     #t]
    [(read-from-minibuffer)
     ;; Version 15: `()` outside an invoke (a hook function, an init file).
     (define invoke (let ([v (field1 datum 'invoke)]) (and v (not (null? v)) v)))
     (define caller (and invoke (hash-ref (mock-live m) invoke #f)))
     (cond
       [(and invoke (not caller))
        (reply-error m id "not-running" (format "read-from-minibuffer for invoke ~a, which is not running" invoke))]
       [(and caller (eq? (lisp-effect m caller) 'pure))
        (reply-error m id "effect-denied"
                     (format "~a is declared pure and may not open a prompt, which is local" caller))]
       [(pair? (mock-reads m))
        (reply-error m id "minibuffer-active" "Command attempted to use minibuffer while in minibuffer")]
       [else
        (set-mock-prompt?! m #t)
        (hash-set! mock-open-reads m (append (mock-reads m) (list (cons id datum))))])
     #t]
    [(create-buffer)
     (define invoke (let ([v (field1 datum 'invoke)]) (and v (not (null? v)) v)))
     (define caller (and invoke (hash-ref (mock-live m) invoke #f)))
     (define name (field1 datum 'name))
     (define taken (cons "*scratch*" (map cdr (mock-buffers m))))
     (cond
       [(and invoke (not caller))
        (reply-error m id "not-running" (format "create-buffer for invoke ~a, which is not running" invoke))]
       [(and caller (eq? (lisp-effect m caller) 'pure))
        (reply-error m id "effect-denied"
                     (format "~a is declared pure and may not make a buffer, which is local" caller))]
       [(not (and (string? name) (positive? (string-length name))))
        (reply-error m id "bad-message" "a buffer needs a name")]
       [else
        (define unique
          (if (member name taken)
              (for/first ([n (in-naturals 2)]
                          #:unless (member (format "~a<~a>" name n) taken))
                (format "~a<~a>" name n))
              name))
        (define buffer (mock-next-node m))
        (set-mock-next-node! m (add1 buffer))
        (set-mock-buffers! m (append (mock-buffers m) (list (cons buffer unique))))
        (when (field1 datum 'show) (set-mock-current! m buffer))
        (reply-ok m id (list buffer unique))])
     #t]
    [(gc-pause)
     (set-mock-gc-pauses! m (cons (list (field1 datum 'us) (field1 datum 'major)) (mock-gc-pauses m)))
     #t]
    [(define-command)
     (define effect (field1 datum 'effect))
     (cond
       [(memq effect '(pure local reversible external))
        (set-mock-commands! m
                            (cons (list* (field1 datum 'name) effect (field1 datum 'doc) (field datum 'source))
                                  (mock-commands m)))
        (reply-ok m id #t)]
       [else (reply-error m id "bad-message" (format "unknown effect class ~a" effect))])
     #t]
    [(label-key) (reply-ok m id #t) #t]
    [(define-face) (reply-ok m id #t) #t]
    [(define-package) (reply-ok m id #t) #t]
    [(define-setting)
     ;; A value set before it was defined is kept, as the core keeps it.
     (define name (field1 datum 'name))
     (define value (hash-ref (mock-settings m) name (lambda () (field1 datum 'default))))
     (hash-set! (mock-settings m) name value)
     (reply-ok m id value)
     #t]
    [(define-mode)
     (define name (field1 datum 'name))
     (cond
       [(regexp-match? #rx"-mode$" name)
        (set-mock-modes! m (cons name (mock-modes m)))
        (reply-ok m id #t)]
       [else (reply-error m id "bad-input" (format "a mode's name ends in -mode: ~s" name))])
     #t]
    [(message) #t]
    [(bind-key)
     (define layer (field1 datum 'layer))
     (define key (field1 datum 'key))
     (cond
       ;; Emacs's names of keymaps, and their parts for evil's states, are the core's
       ;; other names of layers (decision 0125).
       [(not (or (member layer '("global" "page" "page/normal" "page/emacs" "role:link"))
                 (regexp-match? #rx"-map(/[a-z]+)?$" layer)))
        (reply-error m id "unknown-layer" (format "no layer ~s" layer))]
       [(or (not (string? key)) (string=? key "") (regexp-match? #rx"^ | $|  " key))
        (reply-error m id "bad-key" (format "cannot parse key ~s" key))]
       [else
        (set-mock-bindings! m (cons (list layer key (field1 datum 'command)) (mock-bindings m)))
        (reply-ok m id #t)])
     #t]
    [(subscribe)
     (define event (field1 datum 'event))
     (define handler (field1 datum 'handler))
     (cond
       [(or (equal? event "after-change")
            (and handler (member event mock-events)))
        (set-mock-subscriptions! m (cons (if handler (list event handler) event)
                                         (mock-subscriptions m)))
        (reply-ok m id #t)]
       [else (reply-error m id "unknown-event" (format "no hook ~s" event))])
     #t]
    ;; Protocol 28 (decision 0186): a hook defined here is one the mock names; runs,
    ;; services and pushed answers are kept in `messages` only.
    [(define-hook)
     (set! mock-events (cons (field1 datum 'name) mock-events))
     (reply-ok m id #t)
     #t]
    [(run-hook provide-service service-set)
     (reply-ok m id #t)
     #t]
    [(unsubscribe)
     (define handler (field1 datum 'handler))
     (define before (mock-subscriptions m))
     (set-mock-subscriptions! m (filter (lambda (s) (not (and (pair? s) (equal? (cadr s) handler))))
                                        before))
     (reply-ok m id (not (equal? before (mock-subscriptions m))))
     #t]
    [(ops)
     (define base (field1 datum 'base))
     (cond
       [(not (equal? (field1 datum 'buffer) 1)) (reply-error m id "unknown-buffer" "no such buffer")]
       [(and base (not (equal? base (mock-rev m))))
        (reply-error m id "stale" (format "the batch was made for revision ~a, the buffer is at ~a"
                                          base (mock-rev m)))]
       [else
        ;; A batch applies whole or not at all: work on copies and install them at the end.
        (define saved (for/hasheqv ([(k n) (in-hash (mock-nodes m))]) (values k (struct-copy node n))))
        (define saved-next (mock-next-node m))
        (define result (apply-ops m (mock-text m) (mock-point m) (field datum 'list)))
        (cond
          [(pair? (car result))
           (hash-clear! (mock-nodes m))
           (for ([(k n) (in-hash saved)]) (hash-set! (mock-nodes m) k n))
           (set-mock-next-node! m saved-next)
           (reply-error m id (car (car result)) (cdr (car result)))]
          [else
           (set-mock-text! m (car result))
           (set-mock-point! m (cadr result))
           (set-mock-rev! m (add1 (mock-rev m)))
           (set-mock-batches! m (cons (list (field1 datum 'invoke) (field datum 'list)) (mock-batches m)))
           (reply-ok m id (list (mock-rev m) (caddr result)))])])
     #t]
    [(query)
     (define text (mock-text m))
     (define limit (string-length text))
     (cond
       [(and (not (equal? (field1 datum 'buffer) 1))
             (not (memq (car (field datum 'get)) '(setting hookp))))
        (reply-error m id "unknown-buffer" "no such buffer")]
       [else
        (match (field datum 'get)
          [(list 'point) (reply-ok m id (mock-point m))]
          [(list 'hookp name) (reply-ok m id (and (member name mock-events) #t))]
          [(list 'point-max) (reply-ok m id limit)]
          [(list 'char-after pos)
           (cond
             [(> pos limit)
              (reply-error m id "out-of-range" (format "char-after ~a but point-max is ~a" pos limit))]
             [(= pos limit) (reply-ok m id '())]
             [else (reply-ok m id (char->integer (string-ref text pos)))])]
          [(list 'buffer-substring start end)
           (if (<= start end limit)
               (reply-ok m id (substring text start end))
               (reply-error m id "out-of-range"
                            (format "buffer-substring ~a..~a but point-max is ~a" start end limit)))]
          [(list 'rev) (reply-ok m id (mock-rev m))]
          [(list 'text-property pos _)
           (if (<= pos limit)
               (reply-ok m id '())
               (reply-error m id "out-of-range" (format "position ~a but point-max is ~a" pos limit)))]
          [(list 'position) (reply-ok m id (list 1 (mock-point m)))]
          [(list 'position-at pos) (reply-ok m id (list 1 pos))]
          [(list 'offset-of n offset) (reply-ok m id (if (eqv? n 1) (min offset limit) '()))]
          [(list 'focus) (reply-ok m id 1)]
          [(list 'document) (reply-ok m id 2)]
          [(list 'node n)
           (define found (mock-node m n))
           (cond
             [(not found) (reply-error m id "unknown-node" (format "no node ~a" n))]
             [else
              (reply-ok
               m id
               `(("kind" ,(symbol->string (node-kind found)))
                 ("name" "")
                 ("authority" "owned")
                 ("parent" ,(or (node-parent found) '()))
                 ("children" ,(node-children found))
                 ,@(case (node-kind found)
                     [(element)
                      `(("tag" ,(node-tag found))
                        ("role" ,(mock-role found))
                        ("attrs" ,(node-attrs found)))]
                     [(text)
                      `(("length" ,(string-length (mock-node-text m n)))
                        ("buffer" ,(eqv? n 1)))]
                     [else '()])))])]
          [(list 'text n)
           (if (mock-node m n)
               (reply-ok m id (mock-node-text m n))
               (reply-error m id "unknown-node" (format "no node ~a" n)))]
          [(list 'element-by-id root name)
           (cond
             [(not (mock-node m root)) (reply-error m id "unknown-node" (format "no node ~a" root))]
             [else
              (define found
                (let find ([n root])
                  (define here (mock-node m n))
                  (cond
                    [(equal? (assoc "id" (node-attrs here)) (list "id" name)) n]
                    [else (for/or ([c (in-list (node-children here))]) (find c))])))
              (reply-ok m id (or found '()))])]
          [(list 'setting name)
           (if (hash-has-key? (mock-settings m) name)
               (reply-ok m id (hash-ref (mock-settings m) name))
               (reply-error m id "bad-input" (format "no setting ~a" name)))]
          [(list 'packages)
           ;; One package, as a core with the envrc package compiled in lists it.
           (reply-ok m id (list (list "envrc" "native" "0.1.0" #t (list (list "on" #f)))))]
          [(list 'buffers)
           (reply-ok m id (cons (list 1 "*scratch*")
                                (for/list ([b (in-list (mock-buffers m))]) (list (car b) (cdr b)))))]
          [(list 'elements root (list* kind names) attrs limit after)
           ;; Like the core, without its bound on the nodes visited, and with no text
           ;; positions: the mock keeps no projection of a page.
           (define top (if (null? root) 2 root))
           (cond
             [(not (mock-node m top)) (reply-error m id "unknown-node" (format "no node ~a" top))]
             [(and (not (null? after)) (not (memv after (subtree m top))))
              (reply-error m id "out-of-range" (format "node ~a is not below node ~a" after top))]
             [else
              (define below (cdr (subtree m top)))
              (define rest (if (null? after) below (let ([tail (memv after below)]) (if tail (cdr tail) below))))
              (define matches
                (for/list ([n (in-list rest)]
                           #:when (let ([found (mock-node m n)])
                                    (and (eq? (node-kind found) 'element)
                                         (member (if (eq? kind 'role) (mock-role found) (node-tag found))
                                                 names))))
                  n))
              (define page (if (> (length matches) limit) (take matches limit) matches))
              (reply-ok
               m id
               (list (for/list ([n (in-list page)])
                       (define found (mock-node m n))
                       (list n (node-tag found) (mock-role found) '()
                             (filter (lambda (a) (member (car a) attrs)) (node-attrs found))))
                     (if (> (length matches) limit) (last page) '())))])]
          [_ (reply-error m id "bad-message" "unknown query")])])
     #t]
    [else #t]))

;; ---------------------------------------------------------------------------------------------
;; The node table

(define (insert-at lst index v)
  (define i (if (and index (<= index (length lst))) index (length lst)))
  (append (take lst i) (list v) (drop lst i)))

;; Build `content` (wire form) under `parent` at `index` (#f appends). Returns the new id.
(define (insert-content! m parent index content)
  (define id (mock-next-node m))
  (set-mock-next-node! m (add1 id))
  (define p (mock-node m parent))
  (match content
    [(list 'text str) (hash-set! (mock-nodes m) id (node 'text #f '() parent '() str))]
    [(list* 'element tag attrs _) (hash-set! (mock-nodes m) id (node 'element tag attrs parent '() #f))])
  (set-node-children! p (insert-at (node-children p) index id))
  (match content
    [(list* 'element _ _ children)
     (for ([child (in-list children)]) (insert-content! m id #f child))]
    [_ (void)])
  id)

(define (unlink! m id)
  (define n (mock-node m id))
  (define p (mock-node m (node-parent n)))
  (set-node-children! p (remv id (node-children p))))

(define (subtree m id)
  (cons id (append-map (lambda (c) (subtree m c)) (node-children (mock-node m id)))))

;; Apply a batch to (text, point) and the node table. Returns (list text point created-ids),
;; or (list (cons kind message)) if any operation is invalid; the caller then restores the
;; node table, so nothing is applied.
(define (apply-ops m text point ops)
  (define created '())
  (define (fail kind fmt . args) (list (cons kind (apply format fmt args))))
  (define (resolve ref)
    (match ref
      [(list 'new k) (and (< k (length created)) (list-ref (reverse created) k))]
      [(? exact-nonnegative-integer? n) (and (mock-node m n) n)]
      [_ #f]))
  (let loop ([text text] [point point] [ops ops])
    (define limit (string-length text))
    (match ops
      ['() (list text point (reverse created))]
      [(cons (list 'insert-node parent index content) more)
       (define p (resolve parent))
       (cond
         [(not p) (fail "unknown-node" "no node ~a" parent)]
         [(eq? (node-kind (mock-node m p)) 'text)
          (fail "not-a-container" "node ~a is a text node and cannot have children" p)]
         [else
          (set! created (cons (insert-content! m p (if (null? index) #f index) content) created))
          (loop text point more)])]
      [(cons (list 'remove-node ref) more)
       (define n (resolve ref))
       (cond
         [(not n) (fail "unknown-node" "no node ~a" ref)]
         [(memv n '(0 1 2)) (fail "cannot-remove" "node ~a holds a buffer or is the root" n)]
         [else
          (unlink! m n)
          (for ([gone (in-list (subtree m n))]) (hash-remove! (mock-nodes m) gone))
          (loop text point more)])]
      [(cons (list 'move-node ref parent index) more)
       (define n (resolve ref))
       (define p (resolve parent))
       (cond
         [(not (and n p)) (fail "unknown-node" "no node ~a or ~a" ref parent)]
         [(or (memv n '(0 1 2)) (memv p (subtree m n))
              (eq? (node-kind (mock-node m p)) 'text))
          (fail "not-a-container" "node ~a cannot be moved into node ~a" n p)]
         [else
          (unlink! m n)
          (set-node-parent! (mock-node m n) p)
          (set-node-children! (mock-node m p)
                              (insert-at (node-children (mock-node m p)) (if (null? index) #f index) n))
          (loop text point more)])]
      [(cons (list 'set-attr ref name value) more)
       (define n (resolve ref))
       (cond
         [(not n) (fail "unknown-node" "no node ~a" ref)]
         [(not (eq? (node-kind (mock-node m n)) 'element))
          (fail "not-an-element" "node ~a is not an element" n)]
         [else
          (define found (mock-node m n))
          (define others (filter (lambda (a) (not (equal? (car a) name))) (node-attrs found)))
          (set-node-attrs! found (if (null? value) others (append others (list (list name value)))))
          (loop text point more)])]
      [(cons (list 'set-position ref offset) more)
       (if (and (eqv? (resolve ref) 1) (<= offset limit))
           (loop text offset more)
           (fail "unknown-node" "node ~a is not text of buffer 1" ref))]
      [(cons (list 'insert pos str) more)
       (if (<= pos limit)
           (loop (string-append (substring text 0 pos) str (substring text pos))
                 (if (<= pos point) (+ point (string-length str)) point)
                 more)
           (fail "out-of-range" "insert at ~a but point-max is ~a" pos limit))]
      [(cons (list 'delete start end) more)
       (if (<= start end limit)
           (loop (string-append (substring text 0 start) (substring text end))
                 (cond [(>= point end) (- point (- end start))]
                       [(> point start) start]
                       [else point])
                 more)
           (fail "out-of-range" "delete ~a..~a but point-max is ~a" start end limit))]
      [(cons (list 'set-point pos) more)
       (if (<= pos limit)
           (loop text pos more)
           (fail "out-of-range" "set-point ~a but point-max is ~a" pos limit))]
      [(cons (list 'set-prop start end _ _) more)
       (if (<= start end limit)
           (loop text point more)
           (fail "out-of-range" "set-prop ~a..~a but point-max is ~a" start end limit))]
      [(cons other _) (fail "out-of-range" "unknown operation ~e" other)])))
