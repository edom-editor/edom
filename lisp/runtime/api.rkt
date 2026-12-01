#lang racket/base
;; The contract between the Lisp front ends (elisp-lite, control) and the runtime.
;;
;; Front ends edit text through a `buffer-backend` and register commands and key bindings here.
;; The runtime (workstream D) supplies a backend that speaks the wire protocol and installs sinks
;; that forward registrations to the core. Tests use `make-string-buffer`, which needs no core.
;;
;; Positions are 0-based character offsets and ranges are half-open, exactly as in
;; docs/reference/protocol.md section 4. (elisp-lite converts to Elisp's 1-based positions itself.)
;;
;; This file is fixed in Step 0. Propose changes to the lead session rather than editing it in a
;; workstream. (The invoke context was added with the lead's authorisation: docs/design/decisions/control-lisp.md,
;; D-18. The tree API and hooks came with protocol version 2; running commands, making
;; buffers and listing elements with version 3, docs/design/decisions/protocol-3.md.)

(require racket/contract/base
         racket/list
         racket/string
         "error.rkt"
         "package.rkt"
         (only-in "source-path.rkt" noted-form source-file-string))

;; Packages see the control Lisp, which passes these on as they are; they run in the
;; caller's context, through the backends, which the core holds to the command's class and
;; the package's grants. The rest of the contract is protected (SEC-0082): registries,
;; sinks, backends and the structs that name a principal are the runtime's, and code under
;; a guarded package's inspector cannot reach them however it names this module.
(provide
 (contract-out
  [current-buffer-id (-> exact-nonnegative-integer?)]
  [command-focus (-> exact-nonnegative-integer?)]
  [focused-node (-> exact-nonnegative-integer?)]
  [buffer-document (-> exact-nonnegative-integer?)]
  [buffer-revision (-> exact-nonnegative-integer?)]
  [buffer-position (-> (cons/c exact-nonnegative-integer? exact-nonnegative-integer?))]
  [buffer-position-at
   (-> exact-nonnegative-integer? (cons/c exact-nonnegative-integer? exact-nonnegative-integer?))]
  [buffer-offset-of
   (-> exact-nonnegative-integer? exact-nonnegative-integer? (or/c exact-nonnegative-integer? #f))]
  [buffer-set-position! (-> exact-nonnegative-integer? exact-nonnegative-integer? void?)]
  [buffer-text-property (-> exact-nonnegative-integer? string? any)]
  [node-kind (-> exact-nonnegative-integer? string?)]
  [node-tag (-> exact-nonnegative-integer? (or/c string? #f))]
  [node-role (-> exact-nonnegative-integer? (or/c string? #f))]
  [node-authority (-> exact-nonnegative-integer? string?)]
  [node-parent (-> exact-nonnegative-integer? (or/c exact-nonnegative-integer? #f))]
  [node-children (-> exact-nonnegative-integer? (listof exact-nonnegative-integer?))]
  [node-attributes (-> exact-nonnegative-integer? (listof (cons/c string? string?)))]
  [node-attribute (-> exact-nonnegative-integer? string? (or/c string? #f))]
  [node-text (-> exact-nonnegative-integer? string?)]
  [element-by-id (-> exact-nonnegative-integer? string? (or/c exact-nonnegative-integer? #f))]
  [node-insert!
   (-> exact-nonnegative-integer? (or/c exact-nonnegative-integer? #f) any/c
       exact-nonnegative-integer?)]
  [node-remove! (-> exact-nonnegative-integer? void?)]
  [node-move!
   (-> exact-nonnegative-integer? exact-nonnegative-integer? (or/c exact-nonnegative-integer? #f)
       void?)]
  [node-set-attribute! (-> exact-nonnegative-integer? string? (or/c string? #f) void?)]
  [struct element-info
    ([id exact-nonnegative-integer?]
     [tag string?]
     [role (or/c string? #f)]
     [start (or/c exact-nonnegative-integer? #f)]
     [attributes (listof (cons/c string? string?))])]
  [element-attribute (-> element-info? string? (or/c string? #f))]
  [elements-by-role
   (->* ((or/c string? (listof string?)))
        ((or/c exact-nonnegative-integer? #f) #:attributes (listof string?))
        (listof element-info?))]
  [elements-by-tag
   (->* ((or/c string? (listof string?)))
        ((or/c exact-nonnegative-integer? #f) #:attributes (listof string?))
        (listof element-info?))]
  [command-buffer (-> exact-nonnegative-integer?)]
  [create-buffer (->* (string?) (string? #:show? any/c) exact-nonnegative-integer?)]
  [buffer-list (-> (listof (cons/c exact-nonnegative-integer? string?)))]
  [buffer-name (->* () (exact-nonnegative-integer?) (or/c string? #f))]
  [switch-to-buffer (-> (or/c exact-nonnegative-integer? string?) void?)]
  [kill-buffer (-> (or/c exact-nonnegative-integer? string?) void?)]
  [start-process
   (->* (string?)
        (#:args (listof string?)
         #:directory (or/c string? #f)
         #:environment (listof (cons/c string? string?))
         #:on-output (or/c (-> (or/c 'stdout 'stderr) string? any) #f)
         #:on-exit (or/c (-> (or/c exact-integer? #f) any) #f)
         #:buffer (or/c exact-nonnegative-integer? #f)
         #:lines? any/c)
        exact-nonnegative-integer?)]
  [process-send (-> exact-nonnegative-integer? string? void?)]
  [process-close-input (-> exact-nonnegative-integer? void?)]
  [process-kill (-> exact-nonnegative-integer? void?)]
  [hook-functions (->* ((or/c symbol? string?)) (#:local? any/c)
                       (listof (or/c procedure? symbol?)))]
  [prefix-numeric-value (->* () ((or/c exact-integer? #f)) exact-integer?)]))

(provide (protect-out set-registration-id-base! current-file-broker current-net-broker))

;; How code reaches the network through the core (protocol 24, spec/security/broker.md#R79):
;; `(broker url)` asks the core to fetch URL for the package whose code runs, under its
;; `net` grants, and answers (URL CONTENT-TYPE BODY). #f where nothing brokers.
(define current-net-broker (make-parameter #f))

;; How a guarded package reaches a file the operating system refuses this process (the
;; sandboxed runtime, spec/security/broker.md#R66): `(broker op path data)` asks the
;; core, which checks the package's grant, with op one of 'read (the bytes as a Latin-1
;; string), 'write and 'append (`data` a Latin-1 string), 'list (the names) and 'delete.
;; #f where nothing brokers.
(define current-file-broker (make-parameter #f))

(provide
 (protect-out
  (contract-out
   [struct buffer-backend
     ([insert! (-> exact-nonnegative-integer? string? void?)]
      [delete! (-> exact-nonnegative-integer? exact-nonnegative-integer? void?)]
      [substring (-> exact-nonnegative-integer? exact-nonnegative-integer? string?)]
      [point (-> exact-nonnegative-integer?)]
      [set-point! (-> exact-nonnegative-integer? void?)]
      [point-max (-> exact-nonnegative-integer?)]
      [char-after (-> exact-nonnegative-integer? (or/c char? #f))])]
   [current-buffer-backend (parameter/c (or/c buffer-backend? #f))]
   [buffer-insert! (-> exact-nonnegative-integer? string? void?)]
   [buffer-delete! (-> exact-nonnegative-integer? exact-nonnegative-integer? void?)]
   [buffer-substring (-> exact-nonnegative-integer? exact-nonnegative-integer? string?)]
   [buffer-point (-> exact-nonnegative-integer?)]
   [buffer-set-point! (-> exact-nonnegative-integer? void?)]
   [buffer-point-max (-> exact-nonnegative-integer?)]
   [buffer-char-after (-> exact-nonnegative-integer? (or/c char? #f))]
   [make-string-buffer (->* () (string? exact-nonnegative-integer?) buffer-backend?)]
   [string-buffer-contents (-> buffer-backend? string?)]
   [struct tree-backend
     ([query (-> list? any)]
      [op! (-> list? void?)]
      [insert! (-> any/c any/c any/c exact-nonnegative-integer?)]
      [buffer exact-nonnegative-integer?]
      [focus exact-nonnegative-integer?])]
   [current-tree-backend (parameter/c (or/c tree-backend? #f))]
   [node-info (-> exact-nonnegative-integer? hash?)]
   [max-elements-per-query exact-positive-integer?]
   [node-elements
    (->* ((or/c exact-nonnegative-integer? #f))
         (#:role (or/c string? (listof string?) #f)
          #:tag (or/c string? (listof string?) #f)
          #:attributes (listof string?)
          #:limit exact-positive-integer?
          #:after (or/c exact-nonnegative-integer? #f))
         (values (listof element-info?) (or/c exact-nonnegative-integer? #f)))]
   [struct core-backend
     ([run-command (-> string? list? (or/c exact-integer? #f) (or/c exact-nonnegative-integer? #f)
                       any/c)]
      [create-buffer (-> string? string? boolean? (cons/c exact-nonnegative-integer? string?))]
      [command-buffer (-> exact-nonnegative-integer?)]
      [set-command-buffer! (-> exact-nonnegative-integer? void?)])]
   [current-core-backend (parameter/c (or/c core-backend? #f))]
   [current-minibuffer-reader (parameter/c (or/c procedure? #f))]
   [minibuffer-read
    (->* (string?)
         (#:initial string? #:candidates list? #:require-match? any/c
          #:history (or/c string? #f) #:category (or/c string? #f)
          #:kind (or/c 'y-or-n 'secret 'file 'file-for-writing 'directory 'char #f)
          #:dir (or/c string? #f) #:default (or/c string? #f))
         string?)]
   [run-command
    (->* (string?)
         (#:prefix-arg (or/c exact-integer? #f) #:buffer (or/c exact-nonnegative-integer? #f)
          #:original? any/c)
         #:rest list?
         any/c)]
   [package-list (-> (listof list?))]
   [struct process-backend
     ([start (-> string? (listof string?) (or/c string? #f) (listof (cons/c string? string?))
                 (or/c procedure? #f) (or/c procedure? #f) (or/c exact-nonnegative-integer? #f)
                 exact-nonnegative-integer?)]
      [send (-> exact-nonnegative-integer? string? void?)]
      [close (-> exact-nonnegative-integer? void?)]
      [kill (-> exact-nonnegative-integer? void?)])]
   [current-process-backend (parameter/c (or/c process-backend? #f))]
   [add-hook (->* ((or/c symbol? string?) (or/c procedure? symbol? string?))
                  (any/c any/c #:local? any/c)
                  void?)]
   [remove-hook (->* ((or/c symbol? string?) (or/c procedure? symbol? string?))
                     (any/c #:local? any/c)
                     boolean?)]
   [struct hook-entry ((id exact-positive-integer?) (event string?)
                       (proc (or/c procedure? string?))
                       (package (or/c string? #f))
                       (buffer (or/c exact-nonnegative-integer? #f))
                       (at (or/c string? #f)))]
   [hook-command-caller (-> string? procedure?)]
   [after-hook-procedure (-> procedure? procedure?)]
   [after-hook-procedure? (-> any/c boolean?)]
   [current-registration-at (parameter/c (or/c string? #f))]
   [registration-here (-> (or/c string? #f))]
   [recorded-hooks (-> (listof hook-entry?))]
   [current-hook-sink (parameter/c (-> hook-entry? any))]
   [current-unhook-sink (parameter/c (-> exact-positive-integer? any))]
   [struct hook-definition ((name string?) (doc string?) (args (listof string?))
                            (owner-only? boolean?) (package (or/c string? #f))
                            (at (or/c string? #f)))]
   [define-hook! (->* ((or/c symbol? string?) string? (listof (or/c symbol? string?)))
                      (#:owner-only? any/c)
                      void?)]
   [registered-hook-definitions (-> (listof hook-definition?))]
   [current-hook-definition-sink (parameter/c (-> hook-definition? any))]
   [run-hook-with-args (->* ((or/c symbol? string?)) #:rest list? void?)]
   [current-hook-runner (parameter/c (or/c (-> string? list? any) #f))]
   [current-hook-checker (parameter/c (or/c (-> string? any/c) #f))]
   [registry-hook? (-> (or/c symbol? string?) boolean?)]
   [struct service-provision ((service string?) (function string?) (package (or/c string? #f))
                              (at (or/c string? #f)))]
   [provide-service (-> (or/c symbol? string?) (or/c symbol? string?) void?)]
   [registered-service-provisions (-> (listof service-provision?))]
   [current-service-provision-sink (parameter/c (-> service-provision? any))]
   [service-set (-> (or/c symbol? string?) (or/c exact-nonnegative-integer? #f) any/c void?)]
   [current-service-setter (parameter/c (or/c (-> string? (or/c exact-nonnegative-integer? #f) any/c any) #f))]
   [advice-hows (listof symbol?)]
   [struct advice-entry ((id exact-positive-integer?) (name string?) (kind (or/c 'command 'function))
                         (how symbol?) (proc procedure?) (package (or/c string? #f))
                         (depth exact-integer?))]
   [advice-add (->* ((or/c symbol? string?) symbol? procedure?) (list? #:source (or/c string? #f))
                    void?)]
   [advice-entry-label (-> advice-entry? (or/c string? #f))]
   [advice-entry-source (-> advice-entry? (or/c string? #f))]
   [advice-refused! (-> exact-positive-integer? void?)]
   [registry-advisable (-> string? procedure? procedure?)]
   [advice-mapc (-> procedure? (or/c symbol? string?) void?)]
   [advice-remove (-> (or/c symbol? string?) any/c boolean?)]
   [advice-member-p (-> any/c (or/c symbol? string?) boolean?)]
   [advice-entry-by-id (-> exact-positive-integer? (or/c advice-entry? #f))]
   [recorded-advice (-> (listof advice-entry?))]
   [set-inactive-advice! (-> (listof exact-positive-integer?) void?)]
   [combine-advice (-> (listof advice-entry?) procedure? procedure?)]
   [make-advisable (-> symbol? procedure? procedure?)]
   [current-advice-sink (parameter/c (-> advice-entry? any))]
   [current-unadvice-sink (parameter/c (-> exact-positive-integer? any))]
   [marker? (-> any/c boolean?)]
   [marker-position (-> marker? exact-nonnegative-integer?)]
   [make-marker (-> exact-nonnegative-integer? marker?)]
   [marker-release! (-> marker? void?)]
   [call-with-current-buffer (-> exact-nonnegative-integer? (-> any) any)]
   [current-buffer-switcher
    (parameter/c (or/c (-> exact-nonnegative-integer? (-> any) any) #f))]
   [current-run-original? (parameter/c boolean?)]
   [effect-classes (listof symbol?)]
   [effect-class? (-> any/c boolean?)]
   [struct command
     ([name string?]
      [effect effect-class?]
      [doc string?]
      [source-file string?]
      [source-line exact-positive-integer?]
      [proc procedure?])]
   [register-command! (-> string? effect-class? string? string? exact-positive-integer? procedure? void?)]
   [struct function-definition
     ([name string?]
      [doc string?]
      [file string?]
      [line exact-positive-integer?]
      [effect effect-class?]
      [proc procedure?]
      [package (or/c string? #f)])]
   [register-function!
    (-> string? string? string? exact-positive-integer? effect-class? procedure? void?)]
   [lookup-function-definition (-> string? (or/c function-definition? #f))]
   [registered-functions (-> (listof function-definition?))]
   [current-function-sink (parameter/c (-> function-definition? any))]
   [add-function-source! (-> (-> symbol? (or/c procedure? #f)) void?)]
   [current-function-caller (parameter/c (or/c (-> string? list? any) #f))]
   [current-function-checker (parameter/c (or/c (-> string? any/c) #f))]
   [registry-function (->* ((or/c symbol? string?)) (#:sources? any/c) (or/c procedure? #f))]
   [call-function (-> (or/c symbol? string?) list? any)]
   [lisp->wire-value (->* (any/c) (#:strict? any/c) any/c)]
   [struct package-manifest
     ([name string?]
      [kind (or/c 'lisp 'elisp)]
      [version string?]
      [description string?]
      [depends (listof string?)]
      [source string?])]
   [register-package! (-> string? (or/c 'lisp 'elisp) string? string? (listof string?) string? void?)]
   [registered-packages (-> (listof package-manifest?))]
   [current-package-sink (parameter/c (-> package-manifest? any))]
   [struct setting-definition
     ([name string?]
      [type any/c]
      [default any/c]
      [doc string?]
      [local? boolean?]
      [file string?]
      [line exact-positive-integer?]
      [package (or/c string? #f)])]
   [struct mode-definition
     ([name string?]
      [doc string?]
      [global? boolean?]
      [lighter (or/c string? #f)]
      [layer (or/c string? #f)]
      [file string?]
      [line exact-positive-integer?]
      [package (or/c string? #f)]
      [body (or/c procedure? #f)]
      [init-value? boolean?])]
   [register-mode! (->* (string? string? boolean? (or/c string? #f) (or/c string? #f) string?
                         exact-positive-integer?)
                        (#:body (or/c (-> exact-nonnegative-integer? any) #f)
                         #:init-value? boolean?)
                        void?)]
   [registered-modes (-> (listof mode-definition?))]
   [current-mode-sink (parameter/c (-> mode-definition? any))]
   [struct derived-mode-definition
     ([name string?]
      [parent (or/c string? #f)]
      [doc string?]
      [mode-name string?]
      [layer (or/c string? #f)]
      [file string?]
      [line exact-positive-integer?]
      [package (or/c string? #f)]
      [body (or/c procedure? #f)])]
   [register-derived-mode! (->* (string? (or/c string? #f) string? string? (or/c string? #f) string?
                                 exact-positive-integer?)
                                ((or/c (-> exact-nonnegative-integer? any) #f))
                                void?)]
   [registered-derived-modes (-> (listof derived-mode-definition?))]
   [current-derived-mode-sink (parameter/c (-> derived-mode-definition? any))]
   [buffer-major-modes (-> (listof string?))]
   [buffer-region (-> (or/c (list/c exact-nonnegative-integer? exact-nonnegative-integer?) #f))]
   [register-setting! (-> string? any/c any/c string? boolean? string? exact-positive-integer? void?)]
   [registered-settings (-> (listof setting-definition?))]
   [current-setting-sink (parameter/c (-> setting-definition? any))]
   [struct face-definition
     ([name string?]
      [doc string?]
      [inherit (or/c string? #f)]
      [foreground (listof string?)]
      [background (listof string?)]
      [italic (or/c boolean? 'unset)]
      [bold (or/c boolean? 'unset)])]
   [register-face! (-> face-definition? void?)]
   [registered-faces (-> (listof face-definition?))]
   [current-face-sink (parameter/c (-> face-definition? any))]
   [on-setting-change! (-> string? (-> any/c any) void?)]
   [setting-changed! (-> string? any/c void?)]
   [read-setting (-> string? any/c)]
   [setting-generation (-> exact-nonnegative-integer?)]
   [current-setting-reader (parameter/c (or/c procedure? #f))]
   [current-library-approver (parameter/c (or/c procedure? #f))]
   [lookup-command (-> string? (or/c command? #f))]
   [registered-commands (-> (listof command?))]
   [current-command-sink (parameter/c (-> command? any))]
   [bind-key! (->* (string? string? string?) (#:label (or/c string? #f)) void?)]
   [unbind-key! (-> string? string? void?)]
   [recorded-bindings (-> (listof (list/c string? string? (or/c string? #f))))]
   [current-binding-sink (parameter/c procedure?)]
   [label-key! (-> string? string? (or/c string? #f) void?)]
   [current-label-sink (parameter/c (-> string? string? (or/c string? #f) any))]
   [show-message (-> string? void?)]
   [current-message-sink (parameter/c (-> string? any))]
   [reset-registry! (-> void?)]
   [struct invoke-context
     ([prefix-arg (or/c exact-integer? #f)]
      [args list?])]
   [no-invoke-context invoke-context?]
   [current-invoke-context (parameter/c invoke-context?)]
   [current-prefix-arg (-> (or/c exact-integer? #f))]
   [current-invoke-args (-> list?)])))

;; ---------------------------------------------------------------------------------------------
;; Buffers

;; A buffer is a record of procedures. Every edit a backend makes must reach the core as
;; protocol `ops`, so it lands in the transaction log.
(struct buffer-backend (insert! delete! substring point set-point! point-max char-after))

;; The buffer commands act on. The runtime parameterizes it around each `invoke`.
(define current-buffer-backend (make-parameter #f))

(define (backend who)
  (or (current-buffer-backend)
      (raise (make-exn:fail (format "~a: no current buffer" who) (current-continuation-marks)))))

(define (buffer-insert! pos text)
  (define b (backend 'buffer-insert!))
  ((buffer-backend-insert! b) pos text)
  (markers-after-insert! b pos (string-length text)))
(define (buffer-delete! start end)
  (define b (backend 'buffer-delete!))
  ((buffer-backend-delete! b) start end)
  (markers-after-delete! b start end))
(define (buffer-substring start end)
  ((buffer-backend-substring (backend 'buffer-substring)) start end))
(define (buffer-point) ((buffer-backend-point (backend 'buffer-point))))
(define (buffer-set-point! pos) ((buffer-backend-set-point! (backend 'buffer-set-point!)) pos))
(define (buffer-point-max) ((buffer-backend-point-max (backend 'buffer-point-max))))
(define (buffer-char-after pos) ((buffer-backend-char-after (backend 'buffer-char-after)) pos))

;; Markers: positions that follow the edits made through their buffer's backend, as
;; Emacs's markers do (an insertion at a marker's position goes after it). `save-excursion`
;; keeps point in one. A marker lives until `marker-release!`; edits the core makes itself
;; (a command run with `run-command`) do not move it.
(struct marker (backend [position #:mutable]))
(define live-markers '())

(define (make-marker pos)
  (define m (marker (backend 'make-marker) pos))
  (set! live-markers (cons m live-markers))
  m)

(define (marker-release! m)
  (set! live-markers (remq m live-markers))
  (void))

(define (markers-after-insert! b pos n)
  (for ([m (in-list live-markers)] #:when (eq? (marker-backend m) b))
    (when (> (marker-position m) pos)
      (set-marker-position! m (+ (marker-position m) n)))))

(define (markers-after-delete! b start end)
  (for ([m (in-list live-markers)] #:when (eq? (marker-backend m) b))
    (define p (marker-position m))
    (cond [(>= p end) (set-marker-position! m (- p (- end start)))]
          [(> p start) (set-marker-position! m start)])))

;; Run `thunk` with buffer `buffer` as the current buffer: the buffer API reads and edits
;; it (Emacs's `with-current-buffer`). The runtime supplies how (`current-buffer-switcher`):
;; within a command its edits join the command's undo step. Without a core this raises.
(define current-buffer-switcher (make-parameter #f))
(define (call-with-current-buffer buffer thunk)
  (define switch
    (or (current-buffer-switcher)
        (raise (make-exn:fail "with-current-buffer: no connection to the core"
                              (current-continuation-marks)))))
  (switch buffer thunk))

;; An in-memory buffer with the protocol's semantics, for tests and for running without a core.
;; Point moves through edits like the core's: an insert at or before point advances it.
(define string-buffers (make-weak-hasheq))

(define (make-string-buffer [initial ""] [initial-point (string-length initial)])
  (define text initial)
  (define point initial-point)
  (define (check-pos who pos)
    (unless (<= pos (string-length text))
      (raise-range-error who "buffer" "" pos text 0 (string-length text))))
  (define b
    (buffer-backend
     (lambda (pos str)
       (check-pos 'insert! pos)
       (set! text (string-append (substring text 0 pos) str (substring text pos)))
       (when (<= pos point) (set! point (+ point (string-length str))))
       (void))
     (lambda (start end)
       (check-pos 'delete! end)
       (unless (<= start end) (raise-argument-error 'delete! "start <= end" start))
       (set! text (string-append (substring text 0 start) (substring text end)))
       (cond [(>= point end) (set! point (- point (- end start)))]
             [(> point start) (set! point start)])
       (void))
     (lambda (start end)
       (check-pos 'substring end)
       (unless (<= start end) (raise-argument-error 'substring "start <= end" start))
       (substring text start end))
     (lambda () point)
     (lambda (pos) (check-pos 'set-point! pos) (set! point pos) (void))
     (lambda () (string-length text))
     (lambda (pos)
       (check-pos 'char-after pos)
       (and (< pos (string-length text)) (string-ref text pos)))))
  (hash-set! string-buffers b (lambda () text))
  b)

(define (string-buffer-contents b)
  ((hash-ref string-buffers b
             (lambda () (raise-argument-error 'string-buffer-contents "a string buffer" b)))))

;; ---------------------------------------------------------------------------------------------
;; The tree
;;
;; Everything the core owns is nodes of one tree: elements with a tag and attributes, and text
;; leaves. A buffer is a `document` element holding one text leaf, and the buffer's id is the
;; leaf's node id. These functions read and edit the tree through a `tree-backend`, which the
;; runtime supplies with each invoke. Edits are queued with the text edits of the same
;; command and reach the core in the same `ops` batches, so they are transactions in the
;; core's log and one undo step with the rest of the command. There is no in-memory stand-in
;; as there is for buffers: without a core these raise.
;;
;;   query    a protocol query (`(node 12)`, `(text 12)`, ...) to its answer
;;   op!      queue one tree operation in wire form
;;   insert!  (parent index content) insert now and return the new node's id
;;   buffer   the id of the buffer the command was invoked in
;;   focus    the focused node when the command was invoked

(struct tree-backend (query op! insert! buffer focus))

(define current-tree-backend (make-parameter #f))

(define (tree who)
  (or (current-tree-backend)
      (raise (make-exn:fail (format "~a: no connection to the core's tree" who)
                            (current-continuation-marks)))))

(define (tree-query who get) ((tree-backend-query (tree who)) get))
(define (nil->false v) (if (null? v) #f v))

;; The buffer the command was invoked in, and the node that was focused then: the buffer's
;; own leaf, or the node of a rendered page that point was in (a link's text, say).
(define (current-buffer-id) (tree-backend-buffer (tree 'current-buffer-id)))
(define (command-focus) (tree-backend-focus (tree 'command-focus)))
;; The focused node now.
(define (focused-node) (tree-query 'focused-node '(focus)))

;; The `document` element that holds the current buffer's text leaf.
(define (buffer-document) (tree-query 'buffer-document '(document)))
(define (buffer-revision) (tree-query 'buffer-revision '(rev)))

;; Point as a place in the tree: (cons node offset). For a plain buffer the node is the buffer.
(define (buffer-position)
  (define v (tree-query 'buffer-position '(position)))
  (cons (car v) (cadr v)))
(define (buffer-position-at pos)
  (define v (tree-query 'buffer-position-at `(position-at ,pos)))
  (cons (car v) (cadr v)))
;; The offset in the buffer's text of a tree position, or #f if it is not in this buffer.
(define (buffer-offset-of node offset)
  (nil->false (tree-query 'buffer-offset-of `(offset-of ,node ,offset))))
(define (buffer-set-position! node offset)
  ((tree-backend-op! (tree 'buffer-set-position!)) `(set-position ,node ,offset))
  (void))
;; The value of text property `name` at `pos`, or #f.
(define (buffer-text-property pos name)
  (nil->false (tree-query 'buffer-text-property `(text-property ,pos ,name))))

;; Everything about a node, as a hash from field name to value: "kind" ("root", "element" or
;; "text"), "name", "authority" ("owned", "mirrored", "bridged"), "parent" (id or '()),
;; "children" (ids); for an element "tag", "role" (a string or '()) and "attrs"
;; ((name value) ...); for a text leaf "length" and "buffer" (whether it is a buffer).
(define (node-info node)
  (for/hash ([p (in-list (tree-query 'node-info `(node ,node)))])
    (values (car p) (cadr p))))
(define (node-kind node) (hash-ref (node-info node) "kind"))
(define (node-tag node) (hash-ref (node-info node) "tag" #f))
(define (node-role node) (nil->false (hash-ref (node-info node) "role" '())))
(define (node-authority node) (hash-ref (node-info node) "authority"))
(define (node-parent node) (nil->false (hash-ref (node-info node) "parent")))
(define (node-children node) (hash-ref (node-info node) "children"))
(define (node-attributes node)
  (for/list ([a (in-list (hash-ref (node-info node) "attrs" '()))])
    (cons (car a) (cadr a))))
(define (node-attribute node name)
  (define a (assoc name (node-attributes node)))
  (and a (cdr a)))
;; The text projection of the subtree at `node`: its text, one line per block.
(define (node-text node) (tree-query 'node-text `(text ,node)))
(define (element-by-id root id) (nil->false (tree-query 'element-by-id `(element-by-id ,root ,id))))

;; Insert `content` under `parent` at `index` (#f appends) and return the new node's id.
;; `content` is a string (a text leaf) or `(element "tag" (("attr" "value") ...) child ...)`.
(define (node-insert! parent index content)
  ((tree-backend-insert! (tree 'node-insert!)) parent index content))
(define (node-remove! node)
  ((tree-backend-op! (tree 'node-remove!)) `(remove-node ,node))
  (void))
(define (node-move! node parent index)
  ((tree-backend-op! (tree 'node-move!)) `(move-node ,node ,parent ,(or index '())))
  (void))
;; `value` of #f removes the attribute.
(define (node-set-attribute! node name value)
  ((tree-backend-op! (tree 'node-set-attribute!)) `(set-attr ,node ,name ,(or value '())))
  (void))

;; ---------------------------------------------------------------------------------------------
;; Elements by role or name
;;
;; One query lists the elements below a node that have a role ("link", "heading", "button",
;; "textbox", "img", "list", "listitem", "document") or a local name, in document order,
;; where walking the nodes costs a query for each.

;; One element of the answer: its node id, its local name, its role or #f, where its text
;; starts in the text of the command's buffer (or #f when it has none there), and those of
;; the attributes asked for that it has, as (name . value) pairs.
(struct element-info (id tag role start attributes) #:transparent)

(define (element-attribute e name)
  (define a (assoc name (element-info-attributes e)))
  (and a (cdr a)))

;; The core returns at most this many elements for one query, whatever limit is asked for.
(define max-elements-per-query 1000)

(define (names v) (if (string? v) (list v) v))

;; One `elements` query: the elements below `root` (#f: the document of the command's
;; buffer) with one of the roles `role` or one of the local names `tag` (exactly one of the
;; two is given; each a string or a list of strings). Returns the elements, at most `limit`
;; of them, and a cursor: #f when the subtree is exhausted, else the node to pass as
;; `#:after` to go on. The core also stops after visiting a bounded number of nodes, so a
;; page of the answer can be short, or empty, while the cursor says there is more.
(define (node-elements root
                       #:role [role #f]
                       #:tag [tag #f]
                       #:attributes [attributes '()]
                       #:limit [limit max-elements-per-query]
                       #:after [after #f])
  (unless (and (or role tag) (not (and role tag)))
    (raise-arguments-error 'node-elements "give exactly one of #:role and #:tag"))
  (define match (if role `(role ,@(names role)) `(tag ,@(names tag))))
  (define v
    (tree-query 'node-elements
                `(elements ,(or root '()) ,match ,attributes ,limit ,(or after '()))))
  (values (for/list ([item (in-list (car v))])
            (element-info (list-ref item 0)
                          (list-ref item 1)
                          (nil->false (list-ref item 2))
                          (nil->false (list-ref item 3))
                          (for/list ([a (in-list (list-ref item 4))]) (cons (car a) (cadr a)))))
          (nil->false (cadr v))))

(define (all-elements root role tag attributes)
  (let loop ([after #f] [pages '()])
    (define-values (items next)
      (node-elements root #:role role #:tag tag #:attributes attributes #:after after))
    (if next
        (loop next (cons items pages))
        (apply append (reverse (cons items pages))))))

;; Every element below `root` (default: the document of the command's buffer) with one of
;; the given roles, or local names, in document order. This asks as many times as the
;; subtree needs: once for a page of fewer than 50,000 nodes and 1000 matches.
(define (elements-by-role role [root #f] #:attributes [attributes '()])
  (all-elements root role #f attributes))
(define (elements-by-tag tag [root #f] #:attributes [attributes '()])
  (all-elements root #f tag attributes))

;; ---------------------------------------------------------------------------------------------
;; Commands and buffers of the core
;;
;; A command can run any command the core knows by name, native or Lisp, and make, list,
;; show and remove buffers. The runtime supplies a `core-backend` with each invoke; without
;; a core these raise.
;;
;;   run-command          (name args prefix-arg buffer) run it; #t if a prompt is open after
;;   create-buffer        (name text show?) to (id . name)
;;   command-buffer       the buffer `run-command` names by default
;;   set-command-buffer!  change that buffer

(struct core-backend (run-command create-buffer command-buffer set-command-buffer!))

(define current-core-backend (make-parameter #f))

;; Reading in the minibuffer (protocol 14, decision 0075): the runtime sets this to a
;; procedure (prompt initial candidates require-match? history category kind dir default)
;; that asks the owner and returns the answer, a string, once it is given. The code that
;; asks waits; nothing else does. The owner leaving the prompt raises exn:fail:edom with the
;; kind "quit". In a command, the prompt is the command's; outside one (a hook function, a
;; process callback, an init file: protocol 15, decision 0094) it is the package's, and the
;; code waits on a thread of its own. Code with nobody to wait for it (a setting's watcher)
;; cannot ask.
(define current-minibuffer-reader (make-parameter #f))

(define (minibuffer-read prompt #:initial [initial ""] #:candidates [candidates '()]
                         #:require-match? [require-match? #f] #:history [history #f]
                         #:category [category #f] #:kind [kind #f]
                         #:dir [dir #f] #:default [default #f])
  (define read (current-minibuffer-reader))
  (unless read
    (raise (exn:fail:edom "nothing here can wait for the owner's answer to a prompt"
                          (current-continuation-marks) "not-running")))
  ;; While the owner answers, other commands run and may set settings.
  (dynamic-wind
   void
   (lambda () (read prompt initial candidates (and require-match? #t) history category kind dir default))
   settings-may-have-changed!))

(define (core who)
  (or (current-core-backend)
      (raise (make-exn:fail (format "~a: no connection to the core" who)
                            (current-continuation-marks)))))

;; Run the command `name` with `args` and wait until it has run. Its edits are part of this
;; command's undo step. The core refuses (error kind "effect-denied") a command whose effect
;; class is stronger than the class this command declared: a `local` command cannot run a
;; `reversible` or `external` one. Errors of the command are raised here.
;;
;; The command runs in `buffer`, which must be the buffer keys act on at that moment, or the
;; core refuses with "not-current". The default is `(command-buffer)`: the buffer this
;; command was invoked in, or the one it last showed with `create-buffer` or
;; `switch-to-buffer`. Text this command has queued is sent first, so the command sees it;
;; this command's own edits keep going to the buffer it was invoked in.
;;
;; A command that asks for its argument in the minibuffer opens its prompt and returns at
;; once; the result is then #t: a prompt is open. Otherwise it is #f.
;;
;; With `#:original? #t` the command runs as it is defined, without its advice (protocol 13):
;; what the innermost advice of a native command runs.
(define current-run-original? (make-parameter #f))
(define (run-command name #:prefix-arg [prefix-arg #f] #:buffer [buffer #f] #:original? [original? #f]
                     . args)
  (parameterize ([current-run-original? (and original? #t)])
    ;; Every setting the Lisp sets is set by a command (`package-set`, `setq-local`), and
    ;; any command may set one.
    (dynamic-wind
     void
     (lambda () ((core-backend-run-command (core 'run-command)) name args prefix-arg buffer))
     settings-may-have-changed!)))

(define (command-buffer) ((core-backend-command-buffer (core 'command-buffer))))

;; Make a buffer that visits no file, named `name` or, if a buffer has that name, `name<2>`
;; and so on, holding `text`. With `#:show?` it is shown in the selected window and becomes
;; `(command-buffer)`. Returns its id. A buffer is not undone: `kill-buffer` removes it.
(define (create-buffer name [text ""] #:show? [show? #f])
  (define made ((core-backend-create-buffer (core 'create-buffer)) name text (and show? #t)))
  (when show? ((core-backend-set-command-buffer! (core 'create-buffer)) (car made)))
  (car made))

;; Every package of the core (decision 0039, protocol 7), by name, as
;; (name kind version enabled? ((key value) ...)): kind is "native" for a crate compiled into
;; edom; the settings have their values now, the default where none was set.
(define (package-list)
  (tree-query 'package-list '(packages)))

;; Every buffer as (id . name), in creation order.
(define (buffer-list)
  (for/list ([b (in-list (tree-query 'buffer-list '(buffers)))])
    (cons (car b) (cadr b))))

;; The name of buffer `id`, the current buffer's without one (Emacs's BUFFER is optional).
(define (buffer-name [id (current-buffer-id)])
  (define b (assv id (buffer-list)))
  (and b (cdr b)))

(define (buffer-named who name)
  (define b (findf (lambda (b) (equal? (cdr b) name)) (buffer-list)))
  (unless b (raise (make-exn:fail (format "~a: no buffer named ~s" who name)
                                  (current-continuation-marks))))
  (car b))

;; Show a buffer, given by id or by name, in the selected window. It becomes
;; `(command-buffer)`. This is the core's `switch-to-buffer` command, run with an argument.
(define (switch-to-buffer buffer)
  (define id (if (string? buffer) (buffer-named 'switch-to-buffer buffer) buffer))
  (run-command "switch-to-buffer" id)
  ((core-backend-set-command-buffer! (core 'switch-to-buffer)) id)
  (void))

;; Remove a buffer, given by id or by name: the core's `kill-buffer` command. A buffer that
;; visits a file and has unsaved changes is removed only after the user says yes to the
;; prompt this opens.
(define (kill-buffer buffer)
  (define name
    (if (string? buffer)
        buffer
        (or (buffer-name buffer)
            (raise (make-exn:fail (format "kill-buffer: no buffer ~a" buffer)
                                  (current-continuation-marks))))))
  (run-command "kill-buffer" name)
  (void))

;; ---------------------------------------------------------------------------------------------
;; Hooks

;; Hooks (protocol 11, decision 0056): `(add-hook 'after-save-hook f)` runs `f` whenever
;; the core reports the event, between commands, never during one. The core's events have
;; Emacs's names where Emacs has one (`describe-variable` lists them); each minor mode has
;; `NAME-hook`. `f` is called with the event's arguments (`after-save-hook`: the buffer),
;; or with none if it takes none. `after-change-functions` (also "after-change") gives the
;; runtime's record of a transaction (wire.rkt `hook`: buffer, rev, source, kind, changes,
;; tree). Adding a function twice adds it once; `remove-hook` takes it away. A hook added by
;; a package's file stops running while the package is disabled, and `reload-init` drops
;; every hook with the rest of the runtime.
;; `proc` is a procedure, or a command's name: a command named in a hook runs as a command
;; (`hook-command-caller`). `at` is the file and line of the form that added it, for the
;; message if the core refuses it (decision 0126).
(struct hook-entry (id event proc package buffer at))
(define hooks '()) ; newest first
(define next-hook-id 0)

;; Number this runtime's hook handlers and advice from `base` up (`--id-base`): the sandboxed
;; runtime's start at the core's base, so that its ids and the owner runtime's never meet in
;; the core (spec/security/broker.md#R64). Called before anything is registered.
(define (set-registration-id-base! base)
  (set! next-hook-id base)
  (set! next-advice-id base))

;; Where the control Lisp form being run is, "FILE:LINE", for the messages of registrations
;; the core refuses (decision 0126); #f where no form says.
(define current-registration-at (make-parameter #f))

;; "FILE:LINE" of the registration being made: what `current-registration-at` says, else the
;; top-level form of a control Lisp file that is loading (the control language notes each,
;; decision 0035), the home directory written `~`; #f outside a file's load.
(define (registration-here)
  (or (current-registration-at)
      (let ([form (noted-form)])
        (and form
             (let* ([file (with-handlers ([exn:fail? (lambda (e) (format "~a" (car form)))])
                            (source-file-string (car form)))]
                    [home (let ([h (getenv "HOME")]) (and h (not (string=? h "")) h))]
                    [file (if (and home (string-prefix? file (string-append home "/")))
                              (string-append "~" (substring file (string-length home)))
                              file)])
               (format "~a:~a" file (cdr form)))))))

;; A command named as a hook's function (Emacs's `(add-hook 'prog-mode-hook
;; 'display-line-numbers-mode)`, decision 0121): each run of the hook runs it as `M-x` would,
;; with no arguments, in the hook's buffer; a mode (a name ending in -mode) is turned on, as
;; Emacs's mode functions are when called from Lisp without an argument.
(define (hook-command-caller name)
  (define mode? (regexp-match? #rx"-mode$" name))
  (procedure-rename
   (lambda _
     (if mode? (run-command name #:prefix-arg 1) (run-command name))
     (void))
   (string->symbol name)))

;; A function that runs after the hook's other functions (a minor mode's `:after-hook`).
(struct after-hook (proc) #:property prop:procedure 0)
(define (after-hook-procedure proc) (after-hook proc))
(define (after-hook-procedure? v) (after-hook? v))
;; ---------------------------------------------------------------------------------------------
;; Processes (protocol version 4)
;;
;; A program started with its standard streams as pipes. What it prints arrives in
;; `on-output`, called with the stream ('stdout or 'stderr) and the text, and its end in
;; `on-exit`, called with the exit status or #f when a signal ended it. The callbacks run
;; between commands, never during one, in the order the output came. When `#:buffer` is given
;; (the default is the buffer of the command that started the process) they run with that
;; buffer as the current buffer, so they can insert what was printed; each callback's edits
;; are one undo step. Running a program is effect class `external`: a command that declared
;; less is refused ("effect-denied"). The runtime supplies the backend; without a core these
;; raise.
;;
;;   start   (program args dir env on-output on-exit buffer) to the process id
;;   send    (id text) write to its standard input
;;   close   (id) close its standard input
;;   kill    (id) stop it; on-exit follows with #f

(struct process-backend (start send close kill))

(define current-process-backend (make-parameter #f))

(define (processes who)
  (or (current-process-backend)
      (raise (make-exn:fail (format "~a: no connection to the core" who)
                            (current-continuation-marks)))))

(define (start-process program
                       #:args [args '()]
                       #:directory [dir #f]
                       #:environment [env '()]
                       #:on-output [on-output #f]
                       #:on-exit [on-exit #f]
                       #:buffer [buffer #f]
                       #:lines? [lines? #f])
  ;; With `#:lines?`, `on-output` gets one whole line at a time (without its newline); a
  ;; last line with no newline comes when the process ends.
  (define-values (output exit)
    (if (and lines? on-output)
        (line-callbacks on-output on-exit)
        (values on-output on-exit)))
  ((process-backend-start (processes 'start-process))
   program args dir env output exit buffer))

(define (line-callbacks on-line on-exit)
  (define partial (make-hasheq)) ; stream -> text after its last newline
  (values
   (lambda (stream text)
     (define parts (regexp-split #rx"\n" (string-append (hash-ref partial stream "") text)))
     (hash-set! partial stream (last parts))
     (for ([line (in-list (drop-right parts 1))]) (on-line stream line)))
   (lambda (code)
     ;; Standard output's last line before standard error's (spec/platform/processes.md#R48).
     (for ([stream (in-list '(stdout stderr))])
       (define rest (hash-ref partial stream ""))
       (unless (string=? rest "") (on-line stream rest)))
     (when on-exit (on-exit code)))))

(define (process-send id text) ((process-backend-send (processes 'process-send)) id text))
(define (process-close-input id) ((process-backend-close (processes 'process-close-input)) id))
(define (process-kill id) ((process-backend-kill (processes 'process-kill)) id))

(define current-hook-sink (make-parameter void))
(define current-unhook-sink (make-parameter void))

;; The event's name as the core knows it: `after-change` is `after-change-functions`.
(define (hook-name event)
  (define name (if (symbol? event) (symbol->string event) event))
  (if (equal? name "after-change") "after-change-functions" name))

;; Emacs's (add-hook HOOK FUNCTION &optional DEPTH LOCAL): LOCAL (or `#:local? #t`) adds
;; FUNCTION to the current buffer's own value of the hook (protocol 13, decision 0062), which
;; runs only for that buffer's events, before the global functions, and goes with the buffer.
;; DEPTH is not supported: it must be nil.
(define (hook-buffer who local?)
  (and local?
       (if (current-tree-backend)
           (current-buffer-id)
           (raise (make-exn:fail (format "~a: a local hook is the current buffer's: in a command, or inside with-current-buffer" who)
                                 (current-continuation-marks))))))

;; A hook's function as kept: a procedure, or a command's name as a string.
(define (hook-function f) (if (symbol? f) (symbol->string f) f))

(define (same-hook? h name proc buffer)
  (and (equal? (hook-entry-event h) name)
       (let ([p (hook-entry-proc h)]) (if (procedure? p) (eq? p proc) (equal? p proc)))
       (eqv? (hook-entry-buffer h) buffer)))

(define (add-hook event proc [depth #f] [local #f] #:local? [local? #f])
  (unless (or (not depth) (null? depth))
    (raise-arguments-error 'add-hook "DEPTH is not supported: give #f" "depth" depth))
  (check-unconfined! "add hooks")
  (define name (hook-name event))
  (define f (hook-function proc))
  (define buffer (hook-buffer 'add-hook (and (or local? (and local (not (null? local)))) #t)))
  (unless (for/or ([h (in-list hooks)]) (same-hook? h name f buffer))
    (set! next-hook-id (add1 next-hook-id))
    (define entry
      (hook-entry next-hook-id name f (current-package) buffer (registration-here)))

    (set! hooks (cons entry hooks))
    ((current-hook-sink) entry))
  (void))

;; Whether the code running now may see and remove what `package` added: the owner's code
;; all of it, a guarded principal only its own (spec/lisp/control-library.md#R121). Another's
;; are its closures, and taking them off stops its hooks and timers.
(define (own-or-owner? package)
  (define p (current-package))
  (or (not (package-guarded? p)) (equal? package p)))

;; Emacs's (remove-hook HOOK FUNCTION &optional LOCAL).
(define (remove-hook event proc0 [local #f] #:local? [local? #f])
  (check-unconfined! "remove hooks")
  (define name (hook-name event))
  (define proc (let ([f (hook-function proc0)]) (hash-ref hook-function-originals f (lambda () f))))
  (define buffer (hook-buffer 'remove-hook (and (or local? (and local (not (null? local)))) #t)))
  (define entry
    (for/first ([h (in-list hooks)]
                #:when (and (same-hook? h name proc buffer) (own-or-owner? (hook-entry-package h))))
      h))
  (cond
    [entry
     (set! hooks (remq entry hooks))
     ((current-unhook-sink) (hook-entry-id entry))
     #t]
    [else #f]))

;; The functions on `event`, first added first: its global ones, or with `#:local? #t` the
;; current buffer's own.
(define (hook-functions event #:local? [local? #f])
  (define name (hook-name event))
  (define buffer (hook-buffer 'hook-functions local?))
  (for/list ([h (in-list (reverse hooks))]
             #:when (and (equal? (hook-entry-event h) name) (eqv? (hook-entry-buffer h) buffer)
                         (own-or-owner? (hook-entry-package h))))
    (define p (hook-entry-proc h))
    (cond
      [(string? p) (string->symbol p)]
      ;; Another package's function reaches the owner's code only as one that runs as
      ;; that package, under its guard (spec/security/broker.md#R78).
      ;; Its own package sees it as it added it.
      [(equal? (hook-entry-package h) (current-package)) p]
      [else
       (define wrapped (principal-procedure (hook-entry-package h) p))
       (unless (eq? wrapped p) (hash-set! hook-function-originals wrapped p))
       wrapped])))

;; What `hook-functions` handed out wrapped -> the function as it was added, so that
;; `remove-hook` of what it handed out removes it.
(define hook-function-originals (make-weak-hasheq))

;; ---------------------------------------------------------------------------------------------
;; Hooks of the registry and services (protocol 28, decision 0186)
;;
;; `define-hook!` defines a hook of the core's registry, owned by the package being loaded or
;; whose code runs: any language hears it (`add-hook`), and its package (or the owner's
;; code) runs it with `run-hook-with-args`, which the core sends to every function on it, in
;; every runtime, once the code that runs it is done, as it runs any hook. `provide-service`
;; has a function of this runtime (a `define-function` of the same package) answer a service
;; the core can wait for (`annotate`); `service-set` pushes the answer of one it asks while
;; drawing (`mode-name`, `url-keywords`, ...). The core decides each: another principal's
;; hook is heard only with a `hook` grant, a service answered only with a `service` grant.

(struct hook-definition (name doc args owner-only? package at))
(define hook-definitions '()) ; first defined first
(define current-hook-definition-sink (make-parameter void))

(define (name-string who v)
  (cond [(string? v) v]
        [(symbol? v) (symbol->string v)]
        [else (raise-argument-error who "a name" v)]))

(define (define-hook! name doc args #:owner-only? [owner-only? #f])
  (check-unconfined! "define hooks")
  (define d (hook-definition (name-string 'define-hook name) doc
                             (map (lambda (a) (name-string 'define-hook a)) args)
                             (and owner-only? #t) (current-package) (registration-here)))
  (set! hook-definitions
        (append (filter (lambda (h) (not (equal? (hook-definition-name h) (hook-definition-name d))))
                        hook-definitions)
                (list d)))
  ((current-hook-definition-sink) d)
  (void))

(define (registered-hook-definitions) hook-definitions)

;; How a hook's run and the `hookp` query reach the core: set by the runtime. #f with no core.
(define current-hook-runner (make-parameter #f))
(define current-hook-checker (make-parameter #f))

;; Emacs's (run-hook-with-args HOOK ARGS ...): the core runs HOOK's functions, in every
;; runtime, with ARGS as values; they run once the code that runs it is done.
(define (run-hook-with-args hook . args)
  (define name (hook-name hook))
  (define run (current-hook-runner))
  (unless run
    (raise (exn:fail:edom (format "run-hook-with-args ~a: no core to run it" name)
                          (current-continuation-marks)
                          "not-running")))
  (run name (map lisp->wire-value args))
  (void))

;; Whether the core has a hook `name` a Lisp function may be added to.
(define (registry-hook? hook)
  (define check (current-hook-checker))
  (and check (check (hook-name hook)) #t))

(struct service-provision (service function package at))
(define service-provisions '())
(define current-service-provision-sink (make-parameter void))

(define (provide-service service function)
  (check-unconfined! "answer services")
  (define d (service-provision (name-string 'provide-service service)
                               (name-string 'provide-service function)
                               (current-package) (registration-here)))
  (set! service-provisions
        (append (filter (lambda (p) (not (and (equal? (service-provision-service p)
                                                      (service-provision-service d))
                                              (equal? (service-provision-package p)
                                                      (service-provision-package d)))))
                        service-provisions)
                (list d)))
  ((current-service-provision-sink) d)
  (void))

(define (registered-service-provisions) service-provisions)

(define current-service-setter (make-parameter #f))

;; Push the answer of service SERVICE for BUFFER (#f: a service of no buffer) as VALUE; nil
;; takes it back.
(define (service-set service buffer value)
  (define set (current-service-setter))
  (unless set
    (raise (exn:fail:edom (format "service-set ~a: no core to answer" service)
                          (current-continuation-marks)
                          "not-running")))
  (set (name-string 'service-set service) buffer (lisp->wire-value value))
  (void))

;; ---------------------------------------------------------------------------------------------
;; Advice (protocol 13, decision 0060)
;;
;; (advice-add NAME HOW FUNCTION [PROPS]), Emacs's. NAME is a function this runtime defined
;; at top level (`define` in the control Lisp, which makes it advisable) or else a name of
;; the export registry, a command or a function, native or Lisp, which need not exist yet.
;; The core keeps all advice (decision 0185) and decides it: advice it refuses (another
;; package's command without an `advise` grant, a function answered at once) is dropped here
;; when its answer comes. Advice on a registry name runs around every invocation the core
;; makes (the invoke names it, outermost first); the runtime only holds its functions and
;; combines them. Advice on a function of this runtime's own is run here, from this mirror,
;; and the core says which is off while its package is disabled; so is the advice of a
;; registry function this runtime defines when this runtime calls it directly, by its own
;; package's and the owner's code. Advice belongs to the file that added it; `reload-init`
;; drops it all with the runtime.
;;
;; The combinators, as Emacs's nadvice:
;;   around         (FUNCTION ORIG ARGS ...) in place of the original; ORIG runs it
;;   before         (FUNCTION ARGS ...), then the original
;;   after          the original, then (FUNCTION ARGS ...); the original's value is returned
;;   override       (FUNCTION ARGS ...) in place of the original
;;   before-while   (FUNCTION ARGS ...), and the original only if that is true
;;   before-until   (FUNCTION ARGS ...), and the original only if that is false
;;   after-while    the original, and (FUNCTION ARGS ...) only if it returned true
;;   after-until    the original, and (FUNCTION ARGS ...) only if it returned false
;;   filter-args    the original with the list (FUNCTION ARGS) returns as its arguments
;;   filter-return  (FUNCTION VALUE) of the original's value
;; A command's ARGS are the arguments it was invoked with (`invoke-args`), usually none; its
;; value is its body's, or #t for a native command (decision 0077).
;;
;; PROPS is an association list, Emacs's: `(depth . D)`, D from -100 (outermost) to 100
;; (innermost), 0 by default; of one depth the newest advice is outermost. `(name . N)`
;; names the advice: adding advice of that name again replaces it, and advice-remove takes
;; the name in place of the function.

(define advice-hows
  '(around before after override before-while before-until after-while after-until
    filter-args filter-return))
(struct advice-entry (id name kind how proc package depth))
;; A function advice's target: the package of the file that defined the function it advises
;; (#f: the runtime's own). It runs on that function only (spec/lisp/control-library.md#R128).
(define advice-targets (make-weak-hasheq))
(define advice '()) ; newest first
(define next-advice-id 0)
(define inactive-advice '())
(define current-advice-sink (make-parameter void))
(define current-unadvice-sink (make-parameter void))
;; The names of the functions `make-advisable` made: name -> the packages of the files that
;; defined a function of that name (#f for the runtime's own), in the order they did.
(define advisable (make-hash))

;; The function of `key` that advice of the code running now goes on: its own package's
;; when it defined one; else the one package's that did. Several, none the caller's: for a
;; guarded caller ambiguous (refused), for the owner's code the first (R128). A guarded
;; caller may advise only its own functions (R127).
(define (advice-target key)
  (define definers (hash-ref advisable key '()))
  (define me (current-package))
  (define guarded? (package-guarded? me))
  (cond
    [(member me definers) me]
    [guarded?
     (raise-edom-error "not-allowed"
                       (if (> (length definers) 1)
                           "~a may advise only its own functions: ~a is defined by more than one file"
                           "~a may advise only its own functions: ~a is another's")
                       me key)]
    [else (car definers)]))
;; Advice that PROPS named: (list key name package) -> the function. A name is the package's
;; own: another package's advice of the same name is another piece (R121).
(define named-advice (make-hash))
;; The function `label` names on `key` for the code running now: its own package's, or, for
;; the owner's code, any package's.
(define (named-advice-ref key label)
  (or (hash-ref named-advice (list key label (current-package)) #f)
      (and (not (package-guarded? (current-package)))
           (for/first ([(k v) (in-hash named-advice)]
                       #:when (and (equal? (car k) key) (equal? (cadr k) label)))
             v))))

(define (advice-name who name)
  (cond [(symbol? name) (symbol->string name)]
        [(string? name) name]
        [else (raise-argument-error who "(or/c symbol? string?)" name)]))

(define (advice-prop who props key default ok? what)
  (define p (assq key props))
  (cond
    [(not p) default]
    [(ok? (cdr p)) (cdr p)]
    [else (raise-arguments-error who (format "the ~a property is ~a" key what) key (cdr p))]))

;; Advice id -> its `name` property as a string, and where it was added (FILE:LINE), for the
;; core (protocol 27).
(define advice-labels (make-hasheqv))
(define advice-sources (make-hasheqv))
(define (advice-entry-label a) (hash-ref advice-labels (advice-entry-id a) #f))
(define (advice-entry-source a) (hash-ref advice-sources (advice-entry-id a) #f))

(define (advice-add name how proc [props '()] #:source [source #f])
  (check-unconfined! "add advice")
  (define key (advice-name 'advice-add name))
  (define h (let ([s (symbol->string how)]) (string->symbol (if (regexp-match? #rx"^:" s) (substring s 1) s))))
  (unless (memq h advice-hows)
    (raise-arguments-error 'advice-add
                           "HOW is :around, :before, :after, :override, :before-while, :before-until, :after-while, :after-until, :filter-args or :filter-return"
                           "how" how))
  (unless (and (list? props) (andmap pair? props))
    (raise-argument-error 'advice-add "an association list of properties" props))
  (define depth (advice-prop 'advice-add props 'depth 0
                             (lambda (d) (and (exact-integer? d) (<= -100 d 100)))
                             "an integer from -100 to 100"))
  (define label (advice-prop 'advice-add props 'name #f
                             (lambda (n) (or (symbol? n) (string? n))) "a symbol or a string"))
  ;; Whose function it goes on, before anything is kept (R127, R128).
  (define function? (pair? (hash-ref advisable key '())))
  (define target (and function? (advice-target key)))
  ;; Advice of that name again replaces it.
  (define old (and label (hash-ref named-advice (list key label (current-package)) #f)))
  (when (and old (not (eq? old proc))) (advice-remove name old))
  (when label (hash-set! named-advice (list key label (current-package)) proc))
  (unless (for/or ([a (in-list advice)])
            (and (equal? (advice-entry-name a) key) (eq? (advice-entry-proc a) proc)))
    (set! next-advice-id (add1 next-advice-id))
    (define entry
      (advice-entry next-advice-id key (if function? 'function 'command)
                    h proc (current-package) depth))
    ;; It runs later in the chain it was added in (principals R66).
    (hash-set! advice-chains next-advice-id (current-chain))
    (when label (hash-set! advice-labels next-advice-id (format "~a" label)))
    (when source (hash-set! advice-sources next-advice-id source))
    (hash-set! advice-targets entry target)
    (set! advice (cons entry advice))
    ((current-advice-sink) entry))
  (void))

;; FUNCTION is the advice function, or the name PROPS gave it.
(define (advice-remove name proc)
  (check-unconfined! "remove advice")
  (define key (advice-name 'advice-remove name))
  (define f (if (procedure? proc) proc (named-advice-ref key proc)))
  (define entry
    (for/first ([a (in-list advice)]
                #:when (and (equal? (advice-entry-name a) key) (eq? (advice-entry-proc a) f)
                            (own-or-owner? (advice-entry-package a))))
      a))
  (cond
    [entry
     (set! advice (remq entry advice))
     (for ([(k v) (in-hash (hash-copy named-advice))]
           #:when (and (equal? (car k) key) (eq? v f)
                       (equal? (caddr k) (advice-entry-package entry))))
       (hash-remove! named-advice k))
     ((current-unadvice-sink) (advice-entry-id entry))
     #t]
    [else #f]))

(define (advice-member-p proc name)
  (define key (advice-name 'advice-member-p name))
  (define f (if (procedure? proc) proc (named-advice-ref key proc)))
  (for/or ([a (in-list advice)])
    (and (equal? (advice-entry-name a) key) (eq? (advice-entry-proc a) f))))

;; (advice-mapc F NAME): call (F FUNCTION PROPS) for each piece of advice on NAME, outermost
;; first, PROPS its properties as an association list ((depth . D)). Emacs's.
(define (advice-mapc f name)
  (define key (advice-name 'advice-mapc name))
  (for ([a (in-list (outermost-first
                     (filter (lambda (a) (and (equal? (advice-entry-name a) key)
                                              (own-or-owner? (advice-entry-package a))))
                             advice)))])
    (f (advice-entry-proc a) (list (cons 'depth (advice-entry-depth a)))))
  (void))

(define (advice-entry-by-id id)
  (for/first ([a (in-list advice)] #:when (= (advice-entry-id a) id)) a))

;; Oldest first, as they are sent again to a new core.
(define (recorded-advice) (reverse advice))

;; The core refused advice `id` (decision 0185): it goes from this mirror, and its name with it.
(define (advice-refused! id)
  (define entry (advice-entry-by-id id))
  (when entry
    (set! advice (remq entry advice))
    (for ([(k v) (in-hash (hash-copy named-advice))]
          #:when (and (equal? (car k) (advice-entry-name entry))
                      (eq? v (advice-entry-proc entry))
                      (equal? (caddr k) (advice-entry-package entry))))
      (hash-remove! named-advice k))
    (hash-remove! advice-labels id)
    (hash-remove! advice-sources id)))

;; The advice a direct call here of registry function `key`, which package `definer` defined,
;; runs (decision 0185), outermost first: this runtime's own advice on the name by `definer`
;; or by the owner's code. Another guarded package's advice, which only a grant allows, runs
;; only on the calls the core makes, which it decided.
(define (direct-advice key definer)
  (outermost-first
   (for/list ([a (in-list advice)]
              #:when (and (eq? (advice-entry-kind a) 'command)
                          (equal? (advice-entry-name a) key)
                          (not (memv (advice-entry-id a) inactive-advice))
                          (or (equal? (advice-entry-package a) definer)
                              (not (package-guarded? (advice-entry-package a))))))
     a)))

;; `proc`, registry function `key` of the package whose code runs now, as a direct call here
;; runs it: with `direct-advice` around it.
(define (registry-advisable key proc)
  (define definer (current-package))
  (define (advised . args)
    (define on (if (null? advice) '() (direct-advice key definer)))
    (if (null? on) (apply proc args) (apply (combine-advice on proc) args)))
  (procedure-reduce-arity advised (procedure-arity proc)))

;; Advice id -> the chain it was added in (principals R66).
(define advice-chains (make-hasheqv))

;; The core says which advice is off: its file's package is disabled.
(define (set-inactive-advice! ids) (set! inactive-advice ids) (void))

;; Advice newest first, in the order it runs: the lowest depth outermost, and of one depth
;; the newest (a stable sort keeps that).
(define (outermost-first entries) (sort entries < #:key advice-entry-depth))

;; `orig` with `entries` (outermost first) around it. Each advice function runs as the
;; package that added it.
(define (combine-advice entries orig)
  (for/fold ([inner orig]) ([a (in-list (reverse entries))])
    (define g (advice-entry-proc a))
    (define package (advice-entry-package a))
    (define chain (hash-ref advice-chains (advice-entry-id a) '()))
    (define (f . args)
      (call-in-chain chain (lambda () (call-as-package package (lambda () (apply g args))))))
    (case (advice-entry-how a)
      [(around) (lambda args (apply f inner args))]
      [(before) (lambda args (apply f args) (apply inner args))]
      [(after) (lambda args (begin0 (apply inner args) (apply f args)))]
      [(override) (lambda args (apply f args))]
      [(before-while) (lambda args (and (apply f args) (apply inner args)))]
      [(before-until) (lambda args (or (apply f args) (apply inner args)))]
      [(after-while) (lambda args (and (apply inner args) (apply f args)))]
      [(after-until) (lambda args (or (apply inner args) (apply f args)))]
      [(filter-args)
       (lambda args
         (define new (f args))
         (unless (list? new)
           (raise-arguments-error 'advice ":filter-args advice returns the list of arguments"
                                  "returned" new))
         (apply inner new))]
      [(filter-return) (lambda args (f (apply inner args)))])))

;; The advice that runs now on function `key` that package `definer`'s file defined,
;; outermost first.
(define (function-advice key definer)
  (outermost-first
   (for/list ([a (in-list advice)]
              #:when (and (eq? (advice-entry-kind a) 'function)
                          (equal? (advice-entry-name a) key)
                          (equal? (hash-ref advice-targets a #f) definer)
                          (not (memv (advice-entry-id a) inactive-advice))))
     a)))

;; `proc`, the function `name`, made advisable: called, it runs the advice on `name` that
;; runs now around itself. It keeps `proc`'s name and arity.
(define (make-advisable name proc)
  (define key (symbol->string name))
  ;; This function is its file's: advice goes on it only when added to it (R128).
  (define definer (current-package))
  (hash-update! advisable key
                (lambda (l) (if (member definer l) l (append l (list definer))))
                '())
  (define (advised . args)
    (if (null? advice)
        (apply proc args)
        (let ([on (function-advice key definer)])
          (if (null? on)
              (apply proc args)
              (apply (combine-advice on proc) args)))))
  (procedure-rename (procedure-reduce-arity advised (procedure-arity proc)) name))

(define (recorded-hooks) (reverse hooks))

;; ---------------------------------------------------------------------------------------------
;; Commands and key bindings

(define effect-classes '(pure local reversible external))
(define (effect-class? v) (and (memq v effect-classes) #t))

;; `proc` takes no required arguments; it runs with `current-buffer-backend` and
;; `current-invoke-context` set.
(struct command (name effect doc source-file source-line proc))

(define commands (make-hash))
(define bindings '())

;; Sinks are called on every registration. The runtime installs sinks that send
;; `define-command` and `bind-key` to the core.
(define current-command-sink (make-parameter void))
(define current-binding-sink (make-parameter void))

(define (register-command! name effect doc source-file source-line proc)
  (check-unconfined! "define commands")
  ;; A guarded package takes over no other principal's command (control-library.md R119):
  ;; the core would refuse it, and this table is what an invoke of the name runs.
  (define p (current-package))
  (when (and (package-guarded? p) (hash-ref commands name #f)
             (not (equal? (command-package name) p)))
    (raise (exn:fail:edom (format "~a may not redefine ~a, which ~a defined"
                                  p name (or (command-package name) "the owner"))
                          (current-continuation-marks)
                          "not-allowed")))
  (define c (command name effect doc source-file source-line proc))
  (hash-set! commands name c)
  ;; The package being loaded, or whose command runs: its principal (SEC-0071).
  (record-command-package! name)
  ((current-command-sink) c)
  (void))

(define (lookup-command name) (hash-ref commands name #f))

;; ---------------------------------------------------------------------------------------------
;; Functions of the export registry (protocol 26, decision 0184)
;;
;; A function defined here (the control Lisp's `define-function`) is a cell of the core's
;; registry whose home is this runtime: the core sends its calls here as an `invoke` with
;; `function`. A name this runtime does not define is the registry's: `registry-function`
;; and `call-function` reach it through the core, which decides whether the code that asks
;; may call it (spec/packages/model.md R16, R17). Within this runtime a call is direct,
;; except into another guarded package's function, which goes through the core so that the
;; core decides it as it would from anywhere.

(struct function-definition (name doc file line effect proc package))
(define functions (make-hash))
;; Called on every definition: the runtime installs one that sends `define-function`.
(define current-function-sink (make-parameter void))

(define (register-function! name doc file line effect proc)
  (check-unconfined! "define functions")
  (define p (current-package))
  (define old (hash-ref functions name #f))
  ;; A guarded package takes over no other principal's function (model R7): the core would
  ;; refuse it, and this table is what a call of the name runs here.
  (when (and old (package-guarded? p) (not (equal? (function-definition-package old) p)))
    (raise (exn:fail:edom (format "~a may not redefine ~a, which ~a defined"
                                  p name (or (function-definition-package old) "the owner"))
                          (current-continuation-marks)
                          "not-allowed")))
  (define d (function-definition name doc file line effect proc p))
  (hash-set! functions name d)
  ((current-function-sink) d)
  (void))

(define (lookup-function-definition name) (hash-ref functions name #f))
(define (registered-functions)
  (sort (hash-values functions) string<? #:key function-definition-name))

;; Other places this runtime finds functions by name, each `(lambda (symbol) procedure-or-#f)`:
;; elisp-lite's function cells, once it is loaded. Only the owner's code reaches them
;; directly; a guarded package's code reaches no other package's function but through the
;; core (model R17).
(define function-sources '())
(define (add-function-source! source)
  (unless (memq source function-sources)
    (set! function-sources (append function-sources (list source)))))

;; How a function this runtime does not run itself is called and asked about: set by the
;; runtime to send `call` and the `fboundp` query. #f with no core.
(define current-function-caller (make-parameter #f))
(define current-function-checker (make-parameter #f))

(define (function-name-string who name)
  (cond
    [(string? name) name]
    [(symbol? name) (symbol->string name)]
    [else (raise-argument-error who "a function's name" name)]))

;; The procedure this runtime runs for function `name` when the code running now may call it
;; directly: its own package's, or, for the owner's code, any defined here or (with
;; `sources?`) found in a function source. #f otherwise.
(define (local-function name [sources? #t])
  (define caller (current-package))
  (define guarded? (package-guarded? caller))
  (define d (hash-ref functions name #f))
  (cond
    [(and d (or (not guarded?) (equal? (function-definition-package d) caller)))
     (define proc (function-definition-proc d))
     (define package (function-definition-package d))
     (define (run . args) (call-as-package package (lambda () (apply proc args))))
     ;; With the advice a direct call runs (decision 0185).
     (define on (if (null? advice) '() (direct-advice name package)))
     (if (null? on) run (combine-advice on run))]
    [(or guarded? (not sources?)) #f]
    [else (for/or ([source (in-list function-sources)])
            (source (string->symbol name)))]))

;; Function `name` of the registry as a procedure, or #f when there is none: one this
;; runtime runs (`local-function`), else one the core says it has, called through the core.
;; `#:sources? #f` leaves out the function sources (elisp-lite asking after its own cells).
(define (registry-function name #:sources? [sources? #t])
  (define n (function-name-string 'registry-function name))
  (or (local-function n sources?)
      (let ([check (current-function-checker)])
        (and check
             (check n)
             (lambda args (call-function n args))))))

;; Call function `name` of the registry with `args` and return its value: directly when this
;; runtime runs it for the code running now, else through the core (`call`), which decides
;; and runs it where it lives; the code waits for the answer here, off the editor's thread.
(define (call-function name args)
  (define n (function-name-string 'call-function name))
  (define local (local-function n))
  (cond
    [local (apply local args)]
    [(current-function-caller) => (lambda (call) (call n (map lisp->wire-value args)))]
    [else (raise (exn:fail:edom (format "~a: no function of that name, and no core to ask" n)
                                (current-continuation-marks)
                                "unknown-function"))]))

;; `v` as a VALUE of the wire (protocol section 4), to pass to or return from another
;; runtime or the core: nil and `#f` stay, Elisp's `t` is `#t`, another symbol its name, a
;; character its string, a vector a list. What has no such form (a procedure, a float) is
;; an error with `#:strict? #t`, and nil otherwise.
(define (lisp->wire-value v #:strict? [strict? #t])
  (let walk ([v v])
    (cond
      [(void? v) '()]
      [(or (string? v) (boolean? v) (null? v)) (if (string? v) (string->immutable-string v) v)]
      [(and (exact-integer? v) (<= (- (expt 2 63)) v (sub1 (expt 2 63)))) v]
      [(eq? v 't) #t]
      [(symbol? v) (symbol->string v)]
      [(char? v) (string v)]
      [(list? v) (map walk v)]
      [(vector? v) (map walk (vector->list v))]
      [strict? (raise (exn:fail:edom (format "~e has no form another runtime can read" v)
                                     (current-continuation-marks)
                                     "lisp-error"))]
      [else '()])))

;; Packages (protocol 9, decision 0050): a file loaded as a package (an init file, a
;; `--package` file, an Elisp library) declares itself with a manifest; its commands are
;; those defined while it is `current-package`, which is its `source`. Kept in declaration
;; order and sent before commands when the registrations are sent again.
(struct package-manifest (name kind version description depends source))
(define packages '())
(define current-package-sink (make-parameter void))

(define (register-package! name kind version description depends source)
  (check-unconfined! "declare packages")
  (define p (package-manifest name kind version description depends source))
  (set! packages (append (filter (lambda (q) (not (equal? (package-manifest-name q) name))) packages)
                         (list p)))
  ((current-package-sink) p)
  (void))

(define (registered-packages) packages)

;; Settings (protocol 10, decision 0055): `define-setting` in the control Lisp, an Elisp
;; library's `defcustom`s. Each is sent to the core, which keeps its value; kept here in
;; definition order to send again, after the packages and before the commands. `package`
;; is the loader's name for the file that defined it.
(struct setting-definition (name type default doc local? file line package))
(define settings '())
(define current-setting-sink (make-parameter void))

(define (register-setting! name type default doc local? file line)
  (check-unconfined! "define settings")
  (define d (setting-definition name type default doc local? file line (current-package)))
  (set! settings
        (append (filter (lambda (o) (not (equal? (setting-definition-name o) name))) settings)
                (list d)))
  ((current-setting-sink) d)
  (void))

(define (registered-settings) settings)

;; Faces (protocol 18, decision 0149): `defface` in the control Lisp. Each colour is a list
;; of none, one (`#rrggbb` or a theme's colour) or two `#rrggbb` (light, dark); italic and
;; bold are #t, #f or 'unset (left to what the face inherits).
(struct face-definition (name doc inherit foreground background italic bold) #:transparent)
(define faces '())
(define current-face-sink (make-parameter void))

(define (register-face! d)
  (define name (face-definition-name d))
  (check-guarded-face! d)
  (hash-set! face-owners name (current-package))
  (set! faces
        (append (filter (lambda (o) (not (equal? (face-definition-name o) name))) faces)
                (list d)))
  ((current-face-sink) d)
  (void))

;; Faces of guarded packages (SEC-0106). A face is the package's that defined it: a guarded
;; package may not define again a face the owner or another package defined (it would draw
;; their text its way), its colours given as `#rrggbb` must stand out from the light and the
;; dark background (3:1, as WCAG asks of large text) so that it cannot hide text by drawing
;; it in the background's colour, and it defines at most `guarded-face-limit` faces, each
;; named and documented within bounds.
(define face-owners (make-hash))          ; name -> package, #f for the owner and edom
(define guarded-face-limit 512)
(define (check-guarded-face! d)
  (define p (current-package))
  (when (and p (package-guarded? p))
    (define name (face-definition-name d))
    (define (refuse why) (raise (exn:fail (format "~a may not define face ~a: ~a" p name why)
                                          (current-continuation-marks))))
    (when (> (string-length name) 128) (refuse "its name is longer than 128 characters"))
    (when (> (string-length (face-definition-doc d)) 4096)
      (refuse "its documentation is longer than 4096 characters"))
    (when (hash-has-key? face-owners name)
      (define owner (hash-ref face-owners name))
      (unless (equal? owner p)
        (refuse (if owner (format "~a defined it" owner) "the owner defined it"))))
    (when (and (not (hash-has-key? face-owners name))
               (>= (for/sum ([(_ o) (in-hash face-owners)]) (if (equal? o p) 1 0))
                   guarded-face-limit))
      (refuse (format "it has defined ~a faces already" guarded-face-limit)))
    (define fg (face-definition-foreground d))
    (define bg (face-definition-background d))
    (define why (face-contrast-problem fg bg))
    (when why (refuse why))))

;; `#rrggbb` as a number, or #f for a theme's colour's name.
(define (hex-color c)
  (and (string? c) (regexp-match? #px"^#[0-9a-fA-F]{6}$" c)
       (string->number (substring c 1) 16)))

;; WCAG 2's relative luminance (the sRGB threshold 0.04045, as the core's
;; `core/src/theme/spec.rs`) and contrast ratio.
(define (luminance rgb)
  (define (channel shift)
    (define c (/ (bitwise-and (arithmetic-shift rgb (- shift)) #xff) 255.0))
    (if (<= c 0.04045) (/ c 12.92) (expt (/ (+ c 0.055) 1.055) 2.4)))
  (+ (* 0.2126 (channel 16)) (* 0.7152 (channel 8)) (* 0.0722 (channel 0))))
(define (contrast a b)
  (define la (luminance a))
  (define lb (luminance b))
  (/ (+ (max la lb) 0.05) (+ (min la lb) 0.05)))

;; Why colours `fg` and `bg` (each a list of none, one, or light and dark) may hide text,
;; or #f. A light theme's background and text are taken as white and black, a dark one's
;; as black and white; a theme's colour by name is the theme's and passes.
(define (face-contrast-problem fg bg)
  (define (variant colors light?)
    (cond [(null? colors) #f]
          [(null? (cdr colors)) (car colors)]
          [light? (car colors)]
          [else (cadr colors)]))
  (for/or ([light? (list #t #f)])
    (define f (hex-color (variant fg light?)))
    (define b (hex-color (variant bg light?)))
    (define theme-bg (if light? #xffffff #x000000))
    (define theme-fg (if light? #x000000 #xffffff))
    (define shown (if light? "light" "dark"))
    (cond
      [(and f b (< (contrast f b) 3))
       (format "its foreground and background are too alike on ~a themes" shown)]
      [(and f (not b) (not (variant bg light?)) (< (contrast f theme-bg) 3))
       (format "its foreground is too close to the background of ~a themes" shown)]
      [(and b (not f) (not (variant fg light?)) (< (contrast theme-fg b) 3))
       (format "its background is too close to the text of ~a themes" shown)]
      [else #f])))

(define (registered-faces) faces)

;; Minor modes (protocol 11, decision 0057): `define-minor-mode` in the control Lisp. The
;; core makes the mode's command, its setting and its hooks `NAME-hook`, `NAME-on-hook` and
;; `NAME-off-hook`. A body (a procedure of the buffer) runs as part of the command that turns
;; the mode on or off (protocol 16, decision 0123): the core hands it on to `run-mode-body`,
;; as for a major mode, which runs it with the buffer current, before the hooks. Kept in
;; definition order to send again, after the settings.
(struct mode-definition (name doc global? lighter layer file line package body init-value?))
(define modes '())
(define current-mode-sink (make-parameter void))

(define (register-mode! name doc global? lighter layer file line
                        #:body [body #f] #:init-value? [init-value? #f])
  (check-unconfined! "define modes")
  (define d (mode-definition name doc global? lighter layer file line (current-package)
                             body init-value?))
  (when body (ensure-run-mode-body!))
  (set! modes
        (append (filter (lambda (o) (not (equal? (mode-definition-name o) name))) modes)
                (list d)))
  ((current-mode-sink) d)
  (void))

(define (registered-modes) modes)

;; Major modes (protocol 13, decision 0061): `define-derived-mode` in the control Lisp. The
;; core makes the mode's command and its hook `NAME-hook`. A body (a procedure of the
;; buffer) runs as part of turning a buffer to the mode (decision 0078): the core hands the
;; command that does on to `run-mode-body`, below, which runs the bodies of the mode and of
;; the Lisp modes it derives from, the farthest first, in the buffer, before the hooks run.
;; Kept in definition order (a parent before the modes derived from it) to send again.
(struct derived-mode-definition (name parent doc mode-name layer file line package body))
(define derived-modes '())
(define current-derived-mode-sink (make-parameter void))

(define (register-derived-mode! name parent doc mode-name layer file line [body #f])
  (check-unconfined! "define modes")
  (define d (derived-mode-definition name parent doc mode-name layer file line (current-package)
                                     body))
  (when body (ensure-run-mode-body!))
  (set! derived-modes
        (append (filter (lambda (o) (not (equal? (derived-mode-definition-name o) name)))
                        derived-modes)
                (list d)))
  ((current-derived-mode-sink) d)
  (void))

(define api-file
  (let ([src (variable-reference->module-source (#%variable-reference))])
    (if (path? src) (path->string src) (format "~a" src))))

;; The Lisp modes `name` is or derives from, nearest first.
(define (derived-mode-chain name)
  (let loop ([name name] [seen '()])
    (define d (and name (not (member name seen))
                   (for/first ([d (in-list derived-modes)]
                               #:when (equal? (derived-mode-definition-name d) name))
                     d)))
    (if d (cons d (loop (derived-mode-definition-parent d) (cons name seen))) '())))

;; The Lisp command the core hands a mode's body to (decisions 0078, 0123).
(define (ensure-run-mode-body!)
  (unless (lookup-command "run-mode-body")
    (parameterize ([current-package #f])
      (register-command! "run-mode-body" 'reversible
                         "Run the body of a mode the Lisp defined in a buffer: (run-mode-body MODE BUFFER). For a major mode, the bodies of it and of the Lisp modes it derives from, the farthest first; for a minor mode, its own. The command that turns a buffer to the mode, or a minor mode on or off, runs it; it is not run by itself."
                         api-file 1 run-mode-body))))

(define (run-mode-body)
  (define args (current-invoke-args))
  (unless (and (= (length args) 2) (string? (car args)) (exact-nonnegative-integer? (cadr args)))
    (raise-arguments-error 'run-mode-body "takes a mode's name and a buffer" "arguments" args))
  (define buffer (cadr args))
  ;; A minor mode's body, with its buffer current (decision 0123).
  (define minor
    (for/first ([d (in-list modes)] #:when (equal? (mode-definition-name d) (car args))) d))
  (when (and minor (mode-definition-body minor))
    (call-as-package (mode-definition-package minor)
                     (lambda ()
                       (call-with-current-buffer
                        buffer (lambda () ((mode-definition-body minor) buffer))))))
  (for ([d (in-list (reverse (derived-mode-chain (car args))))]
        #:when (derived-mode-definition-body d))
    (call-as-package (derived-mode-definition-package d)
                     (lambda ()
                       (call-with-current-buffer
                        buffer (lambda () ((derived-mode-definition-body d) buffer)))))))

(define (registered-derived-modes) derived-modes)

;; The current buffer's major mode and the modes it derives from, nearest first.
(define (buffer-major-modes) (tree-query 'major-mode '(major-mode)))

;; The current buffer's region (protocol 15, decision 0095): (START END), evil's visual
;; selection, or #f when there is none.
(define (buffer-region)
  (define v (tree-query 'region '(region)))
  (and (pair? v) v))

;; What runs when the core says a setting's value changed (or answers its definition with
;; the value it has): an Elisp option's variable follows its setting. One per setting.
(define setting-handlers (make-hash))
(define (on-setting-change! name proc)
  (check-unconfined! "watch settings")
  ;; It runs as the package that set it, whoever reports the change (SEC-0081), in the
  ;; chain it was set in (principals R66, settings-hooks-modes R88).
  (define chain (current-chain))
  (define run (principal-procedure (current-package) proc))
  (hash-set! setting-handlers name (lambda (value) (call-in-chain chain (lambda () (run value))))))
(define (setting-changed! name value)
  (settings-may-have-changed!)
  (define handler (hash-ref setting-handlers name #f))
  (when handler (handler value))
  (void))

;; A count that grows whenever a setting may have changed under the running code: after
;; each command it runs (setting one included), each prompt it waits on and each setting
;; the core says changed. What is read of a setting may be kept while it is the same.
(define settings-generation 0)
(define (setting-generation) settings-generation)
(define (settings-may-have-changed!) (set! settings-generation (add1 settings-generation)))

;; Reading a setting's value from the core, each time: in a command, through its buffer
;; (which may have its own value); outside one, through `current-setting-reader`, which the
;; runtime sets while it is connected.
;;
;; A choice is read back as a symbol, as it is set (decision 0079): `(setopt theme 'ember)`,
;; then `theme` is 'ember, not "ember"; so are the choices in a list or an `or` type. The
;; type is the Lisp's own for a setting it defined, else asked of the core once
;; (`setting-type`, protocol 14) and kept.
;; In the owner's runtime, connected: asks the core whether the Elisp library at a path (a
;; string) may run as the owner (protocol 23, spec/security/principals.md#R72), and returns
;; the name it runs as and its files with their SHA-256s, `(NAME ((FILE SHA) ...))`, once
;; he approved its content; raises
;; when he has not. #f elsewhere (the sandbox, a runtime with no core).
(define current-library-approver (make-parameter #f))

(define current-setting-reader (make-parameter #f))
(define (read-setting name)
  (define value
    (cond
      [(current-tree-backend) (tree-query 'symbol-value `(setting ,name))]
      [(current-setting-reader) => (lambda (read) (read name))]
      [else (raise (make-exn:fail (format "symbol-value: no connection to the core to read ~a" name)
                                  (current-continuation-marks)))]))
  (if (or (string? value) (pair? value))
      (with-symbols (setting-type name) value)
      value))

;; Setting name -> its type as the Lisp writes it, or #f when it could not be known.
(define setting-types (make-hash))

(define (setting-type name)
  (define own (for/first ([d (in-list settings)] #:when (equal? (setting-definition-name d) name))
                (setting-definition-type d)))
  (cond
    [own own]
    [(hash-ref setting-types name #f) => values]
    [else
     (define type
       (with-handlers ([exn:fail? (lambda (e) #f)])
         (define text
           (cond
             [(current-tree-backend) (tree-query 'symbol-value `(setting-type ,name))]
             [(current-setting-reader)
              => (lambda (read) (and (procedure-arity-includes? read 2) (read name 'setting-type)))]
             [else #f]))
         (and (string? text) (read (open-input-string text)))))
     (when type (hash-set! setting-types name type))
     type]))

;; `value` with the strings that are a choice of `type` as symbols.
(define (with-symbols type value)
  (define (choice-names t)
    (for/list ([c (in-list (cdr t))]) (if (symbol? c) (symbol->string c) (format "~a" c))))
  (let walk ([type type] [value value])
    (cond
      [(and (pair? type) (eq? (car type) 'choice) (string? value)
            (member value (choice-names type)))
       (string->symbol value)]
      [(and (pair? type) (eq? (car type) 'list-of) (pair? (cdr type)) (list? value))
       (for/list ([v (in-list value)]) (walk (cadr type) v))]
      [(and (pair? type) (eq? (car type) 'or))
       (or (for/first ([t (in-list (cdr type))]
                       #:when (and (pair? t) (eq? (car t) 'choice) (string? value)
                                   (member value (choice-names t))))
             (string->symbol value))
           value)]
      [else value])))

(define (registered-commands)
  (sort (hash-values commands) string<? #:key command-name))

;; `key` uses the syntax of docs/reference/protocol.md section 10, e.g. "C-c u". A `label` is what
;; which-key shows for the binding instead of the command's docstring (protocol 6); the
;; sink is then called with it as a fourth argument.
(define (bind-key! layer key command-name #:label [label #f])
  (check-unconfined! "bind keys")
  (set! bindings (cons (list layer key command-name) bindings))
  (if label
      ((current-binding-sink) layer key command-name label)
      ((current-binding-sink) layer key command-name))
  (void))

;; Remove the binding of `key` in `layer` (protocol 8), so that what is under it applies: a
;; lower layer's binding, or nothing. Recorded and sent as a binding to #f.
(define (unbind-key! layer key)
  (check-unconfined! "unbind keys")
  (set! bindings (cons (list layer key #f) bindings))
  ((current-binding-sink) layer key #f)
  (void))

;; Name the key sequence `key` of `layer` for which-key: a prefix ("SPC b" is "Buffer") or
;; a binding. #f takes the name away (protocol 6).
(define current-label-sink (make-parameter void))
(define (label-key! layer key label)
  (check-unconfined! "label keys")
  ((current-label-sink) layer key label)
  (void))

;; Say `text` in the echo area and *Messages* (protocol 6). Without a core, on stderr.
(define current-message-sink
  (make-parameter (lambda (text) (eprintf "edom: ~a\n" text))))
(define (show-message text)
  ((current-message-sink) text)
  (void))

(define (recorded-bindings) (reverse bindings))

(define (reset-registry!)
  (hash-clear! commands)
  (set! packages '())
  (set! settings '())
  (set! faces '())
  (hash-clear! face-owners)
  (set! modes '())
  (set! derived-modes '())
  (hash-clear! setting-handlers)
  (set! bindings '())
  (set! hooks '())
  (set! hook-definitions '())
  (set! service-provisions '())
  (set! advice '())
  (set! inactive-advice '())
  (hash-clear! advisable))

;; ---------------------------------------------------------------------------------------------
;; The invoke context

;; What a command was invoked with, apart from the buffer: the fields of the protocol's `invoke`
;; message (docs/reference/protocol.md section 6) that are addressed to the command.
;;   prefix-arg  the numeric prefix argument (`C-u`, digits, an evil count), or #f if none was
;;               given. `C-u` alone arrives as 4 and `-` alone as -1: the core sends a number.
;;   args        the invoke's `args`, a list of protocol values. Empty when a key ran the command.
(struct invoke-context (prefix-arg args))

;; The context outside any invoke: no prefix argument and no arguments.
(define no-invoke-context (invoke-context #f '()))

;; The context of the command being run. The runtime parameterizes it around each `invoke`,
;; next to `current-buffer-backend`. Outside an invoke it is `no-invoke-context`, so a command
;; called directly (from a test, or from another command) sees no prefix argument unless its
;; caller parameterizes this.
(define current-invoke-context (make-parameter no-invoke-context))

(define (current-prefix-arg) (invoke-context-prefix-arg (current-invoke-context)))
(define (current-invoke-args) (invoke-context-args (current-invoke-context)))

;; The prefix argument as a number: `arg` (default: the current prefix argument), or 1 for #f.
(define (prefix-numeric-value [arg (current-prefix-arg)]) (or arg 1))

(module+ test
  (require rackunit)

  (test-case "the invoke context defaults to no prefix argument and no arguments"
    (check-eq? (current-invoke-context) no-invoke-context)
    (check-false (current-prefix-arg))
    (check-equal? (current-invoke-args) '())
    (check-equal? (prefix-numeric-value) 1))

  (test-case "the invoke context is read through its accessors"
    (parameterize ([current-invoke-context (invoke-context 3 '(1 "two"))])
      (check-equal? (current-prefix-arg) 3)
      (check-equal? (current-invoke-args) '(1 "two"))
      (check-equal? (prefix-numeric-value) 3)
      (check-equal? (prefix-numeric-value #f) 1)
      (check-equal? (prefix-numeric-value -2) -2)
      (parameterize ([current-invoke-context no-invoke-context])
        (check-false (current-prefix-arg))))
    (parameterize ([current-invoke-context (invoke-context 0 '())])
      (check-equal? (prefix-numeric-value) 0))
    (check-false (current-prefix-arg)))

  (test-case "string buffer edits and marker-style point"
    (define b (make-string-buffer "hello"))
    (parameterize ([current-buffer-backend b])
      (check-equal? (buffer-point) 5)
      (buffer-insert! 0 "ab")
      (check-equal? (string-buffer-contents b) "abhello")
      (check-equal? (buffer-point) 7)
      (buffer-delete! 5 7)
      (check-equal? (buffer-point) 5)
      (buffer-delete! 0 1)
      (check-equal? (buffer-point) 4)
      (check-equal? (buffer-substring 0 2) "bh")
      (check-equal? (buffer-char-after 0) #\b)
      (check-equal? (buffer-char-after (buffer-point-max)) #f)
      (buffer-set-point! 1)
      (buffer-delete! 0 3)
      (check-equal? (buffer-point) 0)
      (check-exn exn:fail? (lambda () (buffer-insert! 99 "x")))))

  (test-case "no current buffer is an error"
    (check-exn exn:fail? (lambda () (buffer-point))))

  (test-case "registrations are recorded and forwarded to sinks"
    (reset-registry!)
    (define seen '())
    (parameterize ([current-command-sink (lambda (c) (set! seen (cons (command-name c) seen)))]
                   [current-binding-sink (lambda (l k c) (set! seen (cons k seen)))])
      (register-command! "noop" 'pure "Do nothing." "api.rkt" 1 void)
      (bind-key! "global" "C-c n" "noop"))
    (check-equal? (reverse seen) '("noop" "C-c n"))
    (check-equal? (command-effect (lookup-command "noop")) 'pure)
    (check-equal? (recorded-bindings) '(("global" "C-c n" "noop")))
    (check-false (lookup-command "missing"))
    (reset-registry!)))
