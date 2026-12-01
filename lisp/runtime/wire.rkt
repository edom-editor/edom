#lang racket/base
;; Wire protocol v6 (docs/reference/protocol.md): framing, the s-expression subset, and message
;; encoding/decoding for the Lisp side.
;;
;; A wire datum is an exact integer in the signed 64-bit range, a string, a symbol matching
;; [a-z][a-z0-9-]*, a boolean, or a proper list of wire data. Everything sent is checked against
;; that subset and everything received is rejected unless it is in it.

(provide (protect-out protocol-version
         max-frame-length
         (struct-out exn:fail:wire)
         (struct-out exn:fail:wire:malformed)
         datum->wire-string
         wire-string->datum
         frame-bytes
         write-frame
         read-frame

         ;; Lisp -> core
         hello-message
         ready-message
         done-ok-message
         done-error-message
         ops-message
         query-message
         define-command-message
         define-package-message
         define-setting-message
         define-mode-message
         define-derived-mode-message
         advise-message
         unadvise-message
         bind-key-message
         label-key-message
         define-face-message
         unbind-key-message
         message-message
         gc-pause-message
         package-loaded-message
         subscribe-message
         unsubscribe-message
         run-command-message
         define-function-message
         call-message
         define-hook-message
         run-hook-message
         provide-service-message
         service-set-message
         read-from-minibuffer-message
         create-buffer-message
         chain-message
         process-start-message
         process-send-message
         process-close-message
         process-kill-message
         file-message
         net-message
         access-refused-message

         ;; Core -> Lisp
         (struct-out welcome)
         (struct-out invoke)
         invoke-calls-function?
         (struct-out reply)
         (struct-out hook)
         (struct-out named-hook)
         (struct-out cancel)
         (struct-out process-output)
         (struct-out process-exit)
         (struct-out grant)
         (struct-out setting)
         (struct-out advice-state)
         (struct-out load-package)
         (struct-out run-config)
         (struct-out unknown-message)
         decode-core-message
         message-tag
         message-field))

(require "wire-types.rkt"
         "gen/ops.rkt")

;; Defined in wire-types.rkt and gen/ops.rkt, which protect them as this module does its own.
(provide max-nesting-depth
         wire-datum?
         wire-value?
         wire-symbol?
         op-insert
         op-delete
         op-set-point
         op-set-prop
         op-set-position
         op-insert-node
         op-remove-node
         op-move-node
         op-set-attr
         node-content
         node-ref?)

(define protocol-version 29)
(define max-frame-length (* 16 1024 1024))

(struct exn:fail:wire exn:fail ())
;; A known message with missing or ill-typed fields. `tag` is a symbol or #f (not a message at
;; all); `id` is the message's id when it could be read.
(struct exn:fail:wire:malformed exn:fail:wire (tag id))

(define (wire-error fmt . args)
  (raise (exn:fail:wire (string-append "wire: " (apply format fmt args))
                        (current-continuation-marks))))

;; ---------------------------------------------------------------------------------------------
;; Writer
;;
;; Byte-for-byte the Rust writer (protocol/src/sexp.rs): `\\`, `\"`, `\n`, `\t`, `\r`, other
;; control characters as `\U` plus eight hex digits, everything else raw. Racket's own `write`
;; would also be legal on the wire, but it escapes more (`\a`, `\e`, `\uXXXX` for non-graphic
;; characters), and identical output on both sides makes the encodings testable byte for byte.

(define (write-wire-string s out)
  (write-char #\" out)
  (for ([c (in-string s)])
    (case c
      [(#\\) (write-string "\\\\" out)]
      [(#\") (write-string "\\\"" out)]
      [(#\newline) (write-string "\\n" out)]
      [(#\tab) (write-string "\\t" out)]
      [(#\return) (write-string "\\r" out)]
      [else
       (define n (char->integer c))
       (cond
         [(or (< n #x20) (= n #x7f))
          (define hex (string-upcase (number->string n 16)))
          (write-string "\\U" out)
          (write-string (make-string (- 8 (string-length hex)) #\0) out)
          (write-string hex out)]
         [else (write-char c out)])]))
  (write-char #\" out))

(define (write-datum v out)
  (cond
    [(string? v) (write-wire-string v out)]
    [(eq? v #t) (write-string "#t" out)]
    [(eq? v #f) (write-string "#f" out)]
    [(exact-integer? v) (write-string (number->string v) out)]
    [(symbol? v) (write-string (symbol->string v) out)]
    [else
     (write-char #\( out)
     (let loop ([v v] [first? #t])
       (unless (null? v)
         (unless first? (write-char #\space out))
         (write-datum (car v) out)
         (loop (cdr v) #f)))
     (write-char #\) out)]))

;; The text of one datum. Raises exn:fail:wire if `v` is outside the subset.
(define (datum->wire-string v)
  (define problem (datum-problem v))
  (when problem (wire-error "cannot send ~a" problem))
  (define out (open-output-string))
  (write-datum v out)
  (get-output-string out))

;; ---------------------------------------------------------------------------------------------
;; Reader
;;
;; Racket's `read`, restricted three ways:
;;   1. a readtable in which every character that starts syntax outside the subset is an error,
;;      and `#` accepts only `#t` and `#f` (so no #reader, #lang, graphs, vectors, boxes, chars,
;;      keywords, byte strings, regexps, radix prefixes or comments);
;;   2. the `read-accept-*` parameters off, as a second line of defence;
;;   3. a check of the result against the subset.
;; Nesting depth is checked on the text before `read` sees it.
;;
;; The reader is slightly more liberal than the Rust one inside strings only: Racket also
;; accepts octal, `\x`, `\'`, backslash-newline and surrogate-pair `\u` escapes. A peer following
;; section 3 never sends those.

(define (delimiter? c)
  (or (eof-object? c) (char-whitespace? c) (memv c '(#\( #\) #\"))))

(define (read-hash ch in . _)
  (define c (read-char in))
  (define value
    (case c
      [(#\t) #t]
      [(#\f) #f]
      [else (wire-error "expected #t or #f")]))
  (unless (delimiter? (peek-char in)) (wire-error "expected #t or #f"))
  value)

(define (reject-char ch in . _)
  (wire-error "character ~s is not allowed outside strings" ch))

(define wire-readtable
  (for/fold ([rt (make-readtable #f #\# 'non-terminating-macro read-hash)])
            ([c (in-string "'`,;|[]{}\\+./")])
    (make-readtable rt c 'terminating-macro reject-char)))

;; Raise unless the parentheses of `text` nest within the limit. Strings are skipped.
(define (check-nesting text)
  (define n (string-length text))
  (let loop ([i 0] [depth 0] [in-string? #f])
    (when (< i n)
      (define c (string-ref text i))
      (cond
        [in-string?
         (cond [(char=? c #\\) (loop (+ i 2) depth #t)]
               [(char=? c #\") (loop (add1 i) depth #f)]
               [else (loop (add1 i) depth #t)])]
        [(char=? c #\") (loop (add1 i) depth #t)]
        [(char=? c #\()
         (when (> depth max-nesting-depth) (wire-error "nesting too deep"))
         (loop (add1 i) (add1 depth) #f)]
        [(char=? c #\)) (loop (add1 i) (max 0 (sub1 depth)) #f)]
        [else (loop (add1 i) depth #f)]))))

;; The reader parameters, captured once: installing a saved parameterization per frame is much
;; cheaper than a `parameterize` over all of them.
(define hardened-reader
  (parameterize ([current-readtable wire-readtable]
                 [read-case-sensitive #t]
                 [read-square-bracket-as-paren #f]
                 [read-curly-brace-as-paren #f]
                 [read-square-bracket-with-tag #f]
                 [read-curly-brace-with-tag #f]
                 [read-accept-box #f]
                 [read-accept-compiled #f]
                 [read-accept-bar-quote #f]
                 [read-accept-graph #f]
                 [read-accept-dot #f]
                 [read-accept-infix-dot #f]
                 [read-accept-quasiquote #f]
                 [read-accept-reader #f]
                 [read-accept-lang #f]
                 [read-cdot #f]
                 [read-decimal-as-inexact #t]
                 [read-on-demand-source #f])
    (current-parameterization)))

(define (call-with-hardened-reader thunk)
  (call-with-parameterization hardened-reader thunk))

;; Parse exactly one datum (surrounding whitespace allowed). Raises exn:fail:wire.
(define (wire-string->datum text)
  (check-nesting text)
  (define in (open-input-string text))
  (define (read-one)
    (with-handlers ([exn:fail:wire? raise]
                    [exn:fail? (lambda (e) (wire-error "syntax error: ~a" (exn-message e)))])
      (call-with-hardened-reader (lambda () (read in)))))
  (define datum (read-one))
  (when (eof-object? datum) (wire-error "empty payload"))
  (unless (eof-object? (read-one)) (wire-error "trailing data after datum"))
  (define problem (datum-problem datum))
  (when problem (wire-error "received ~a" problem))
  datum)

;; ---------------------------------------------------------------------------------------------
;; Framing

;; The complete frame for `datum`: 4-byte big-endian payload length, then the payload.
(define (frame-bytes datum)
  (define payload (string->bytes/utf-8 (datum->wire-string datum)))
  (define n (bytes-length payload))
  (when (> n max-frame-length) (wire-error "frame of ~a bytes exceeds ~a" n max-frame-length))
  (bytes-append (integer->integer-bytes n 4 #f #t) payload))

;; Write one frame and flush. The frame goes out in a single `write-bytes` call; callers that
;; share a port between threads still have to serialise their calls.
(define (write-frame datum out)
  (write-bytes (frame-bytes datum) out)
  (flush-output out)
  (void))

;; Read one frame. Returns the datum, or eof if the peer closed at a frame boundary.
(define (read-frame in)
  (define header (read-bytes 4 in))
  (cond
    [(eof-object? header) eof]
    [(< (bytes-length header) 4) (wire-error "connection closed inside a frame header")]
    [else
     (define n (integer-bytes->integer header #f #t))
     (when (> n max-frame-length) (wire-error "frame of ~a bytes exceeds ~a" n max-frame-length))
     (define payload (read-bytes n in))
     (when (or (eof-object? payload) (< (bytes-length payload) n))
       (unless (zero? n) (wire-error "connection closed inside a frame")))
     (define text
       (with-handlers ([exn:fail:contract? (lambda (e) (wire-error "payload is not UTF-8"))])
         (bytes->string/utf-8 (if (eof-object? payload) #"" payload))))
     (wire-string->datum text)]))

;; ---------------------------------------------------------------------------------------------
;; Lisp -> core messages

(define (hello-message runtime)
  (check 'hello-message string? "string?" runtime)
  `(hello (protocol ,protocol-version) (runtime ,runtime)))

(define (ready-message) '(ready))

(define (done-ok-message id [value '()])
  (check 'done-ok-message uint? "id" id)
  (check 'done-ok-message wire-value? "wire value" value)
  ;; Nil is written as before version 26: `(ok)`.
  (if (null? value)
      `(done (id ,id) (ok))
      `(done (id ,id) (ok ,value))))

;; An error message is cut to this many characters, then `...` (runtime R69): a `done`
;; always fits a frame.
(define done-message-limit 65536)

(define (done-error-message id kind message)
  (check 'done-error-message uint? "id" id)
  (check 'done-error-message string? "string?" kind)
  (check 'done-error-message string? "string?" message)
  (define cut (if (> (string-length message) done-message-limit)
                  (string-append (substring message 0 done-message-limit) "...")
                  message))
  `(done (id ,id) (error ,kind ,cut)))

;; `invoke` is an invoke id or #f. `base` is the revision the buffer must still have for the
;; batch to apply, or #f to apply it whatever the revision.
(define (ops-message id invoke buffer ops #:base [base #f] #:package [package #f])
  (check 'ops-message uint? "id" id)
  (check 'ops-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  (check 'ops-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'ops-message uint? "buffer id" buffer)
  (check 'ops-message (lambda (v) (or (not v) (uint? v))) "revision or #f" base)
  (check 'ops-message list? "list of operations" ops)
  `(ops (id ,id) (invoke ,(or invoke '())) (buffer ,buffer)
        ,@(if base `((base ,base)) '())
        ,@(if package `((package ,package)) '())
        (list ,@ops)))

;; `get` is a query of the catalogue's (api/catalogue, listed in docs/reference/protocol.md §7
;; `query`; checked by gen/ops.rkt): '(point), '(point-max), `(char-after ,pos), `(buffer-substring ,start ,end),
;; '(rev), `(text-property ,pos ,name), '(position), `(position-at ,pos),
;; `(offset-of ,node ,offset), '(focus), '(document), `(node ,node), `(text ,node),
;; `(element-by-id ,root ,id), '(buffers), '(packages), '(major-mode), '(region) or `(elements ,root ,match ,attrs ,limit ,after):
;; `root` and `after` are node ids or '(), `match` is `(role ,name ...) or `(tag ,name ...),
;; `attrs` a list of attribute names.
;; `invoke` (version 20): the invoke whose code asks, or #f; the core answers for its
;; principal (spec/web/browser-security.md#R29). `package` (version 21): the package whose
;; code asks, which the core answers for when it is not the owner's
;; (spec/security/principals.md#R57).
(define (query-message id buffer get #:invoke [invoke #f] #:package [package #f])
  (check 'query-message uint? "id" id)
  (check 'query-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  (check 'query-message uint? "buffer id" buffer)
  (when invoke (check 'query-message uint? "invoke id" invoke))
  (unless (query-get-ok? get) (raise-argument-error 'query-message "query" get))
  `(query (id ,id) (buffer ,buffer) (get ,@get)
          ,@(if invoke `((invoke ,invoke)) '())
          ,@(if package `((package ,package)) '())))

;; Run command `command` for invoke `invoke` in `buffer` (a buffer id, or #f for the
;; invoke's buffer), with `args` (a list of values) and `prefix-arg` (an integer or #f).
;; `invoke` #f (version 6) is an init file running a native command while it loads;
;; `package` then names it.
;; With `#:positions?` the reply also says where point and the end of the buffer are after
;; the command (`positions`); a core that does not know the field ignores it
;; and answers as before.
(define (run-command-message id invoke buffer command args prefix-arg [package #f]
                             #:original? [original? #f] #:positions? [positions? #f])
  (check 'run-command-message uint? "id" id)
  (check 'run-command-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'run-command-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  (check 'run-command-message (lambda (v) (or (not v) (uint? v))) "buffer id or #f" buffer)
  (check 'run-command-message string? "string?" command)
  (check 'run-command-message (lambda (v) (and (list? v) (wire-value? v))) "list of values" args)
  (check 'run-command-message (lambda (v) (or (not v) (wire-integer? v))) "integer or #f" prefix-arg)
  `(run-command (id ,id) (invoke ,(or invoke '())) (buffer ,(or buffer '())) (command ,command)
                (args ,args) (prefix-arg ,(or prefix-arg '()))
                ,@(if package `((package ,package)) '())
                ,@(if original? '((original #t)) '())
                ,@(if positions? '((positions #t)) '())))

;; Define the function `name` of the export registry (version 26, decision 0184): this
;; runtime answers its calls (an `invoke` with `function`). `effect` is a symbol of the
;; classes; `file` and `line` its source; `package` the loader's name for its package or #f.
(define (define-function-message id name effect doc file line [package #f])
  (check 'define-function-message uint? "id" id)
  (check 'define-function-message string? "string?" name)
  (check 'define-function-message (lambda (v) (memq v '(pure local reversible external)))
         "effect class" effect)
  (check 'define-function-message string? "string?" doc)
  (check 'define-function-message string? "string?" file)
  (check 'define-function-message exact-positive-integer? "line" line)
  (check 'define-function-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(define-function (id ,id) (name ,name) (effect ,effect) (doc ,doc) (source ,file ,line)
                    ,@(if package `((package ,package)) '())))

;; Call function `function` of the export registry with `args` for invoke `invoke` (#f
;; outside one), as `package`'s code (version 26, decision 0184). Answered with its value.
(define (call-message id invoke function args [package #f])
  (check 'call-message uint? "id" id)
  (check 'call-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'call-message string? "string?" function)
  (check 'call-message (lambda (v) (and (list? v) (wire-value? v))) "list of values" args)
  (check 'call-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(call (id ,id) (invoke ,(or invoke '())) (function ,function) (args ,args)
         ,@(if package `((package ,package)) '())))

;; Define hook `name` of the registry (version 28, decision 0186): its package runs it
;; (`run-hook-message`), every language hears it, its functions called with values named
;; `args` (strings). With `owner-only?` only the owner's code hears it.
(define (define-hook-message id name doc args #:owner-only? [owner-only? #f] #:package [package #f])
  (check 'define-hook-message uint? "id" id)
  (check 'define-hook-message string? "string?" name)
  (check 'define-hook-message string? "string?" doc)
  (check 'define-hook-message (lambda (v) (and (list? v) (andmap string? v))) "list of strings" args)
  (check 'define-hook-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(define-hook (id ,id) (name ,name) (doc ,doc) (args ,args)
                ,@(if owner-only? '((owner-only #t)) '())
                ,@(if package `((package ,package)) '())))

;; Run hook `name` with `args` for invoke `invoke` (#f outside one), as `package`'s code
;; (version 28): its functions in every runtime. Answered #t once the run is queued.
(define (run-hook-message id invoke name args [package #f])
  (check 'run-hook-message uint? "id" id)
  (check 'run-hook-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'run-hook-message string? "string?" name)
  (check 'run-hook-message (lambda (v) (and (list? v) (wire-value? v))) "list of values" args)
  (check 'run-hook-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(run-hook (id ,id) (invoke ,(or invoke '())) (name ,name) (args ,args)
             ,@(if package `((package ,package)) '())))

;; Answer service `service` with this runtime's function `function` (version 28): a service
;; the core can draw without (`annotate`), called as any function of the registry.
(define (provide-service-message id service function [package #f])
  (check 'provide-service-message uint? "id" id)
  (check 'provide-service-message string? "string?" service)
  (check 'provide-service-message string? "string?" function)
  (check 'provide-service-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(provide-service (id ,id) (service ,service) (function ,function)
                    ,@(if package `((package ,package)) '())))

;; Set the pushed answer of service `service` for buffer `buffer` (#f: for every buffer) to
;; `value`, nil taking it back (version 28): what the core reads at once while drawing.
(define (service-set-message id invoke service buffer value [package #f])
  (check 'service-set-message uint? "id" id)
  (check 'service-set-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'service-set-message string? "string?" service)
  (check 'service-set-message (lambda (v) (or (not v) (uint? v))) "buffer id or #f" buffer)
  (check 'service-set-message wire-value? "a value" value)
  (check 'service-set-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(service-set (id ,id) (invoke ,(or invoke '())) (service ,service) (buffer ,(or buffer '()))
                (value ,value)
                ,@(if package `((package ,package)) '())))

;; Read an answer in the minibuffer for invoke `invoke` (version 14, decision 0075). The
;; reply comes when the owner answers. `candidates` are strings or (text annotation) lists;
;; `history`, `category` (a string) and `kind` ('y-or-n) may be #f.
(define (read-from-minibuffer-message id invoke prompt initial candidates require-match?
                                      #:history [history #f] #:category [category #f]
                                      #:kind [kind #f] #:package [package #f]
                                      #:dir [dir #f] #:default [default #f])
  (define (opt-string? v) (or (not v) (string? v)))
  (check 'read-from-minibuffer-message uint? "id" id)
  ;; Version 15 (decision 0094): no invoke for a hook function, a callback, an init file.
  (check 'read-from-minibuffer-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'read-from-minibuffer-message string? "string?" prompt)
  (check 'read-from-minibuffer-message string? "string?" initial)
  (check 'read-from-minibuffer-message
         (lambda (cs) (and (list? cs)
                           (andmap (lambda (c) (or (string? c)
                                                   (and (list? c) (= (length c) 2)
                                                        (andmap string? c))))
                                   cs)))
         "a list of strings and (text annotation) lists" candidates)
  (check 'read-from-minibuffer-message opt-string? "string or #f" history)
  (check 'read-from-minibuffer-message opt-string? "string or #f" category)
  (check 'read-from-minibuffer-message
         (lambda (k) (memq k '(#f y-or-n secret file file-for-writing directory char)))
         "#f, y-or-n, secret, file, file-for-writing, directory or char" kind)
  (check 'read-from-minibuffer-message opt-string? "string or #f" package)
  (check 'read-from-minibuffer-message opt-string? "string or #f" dir)
  (check 'read-from-minibuffer-message opt-string? "string or #f" default)
  `(read-from-minibuffer (id ,id) (invoke ,(or invoke '())) (prompt ,prompt) (initial ,initial)
                         (candidates ,candidates) (require-match ,(and require-match? #t))
                         ,@(if history `((history ,history)) '())
                         ,@(if category `((category ,category)) '())
                         ,@(if kind `((kind ,kind)) '())
                         ,@(if package `((package ,package)) '())
                         ,@(if dir `((dir ,dir)) '())
                         ,@(if default `((default ,default)) '())))

;; Make a buffer named `name` (made unique by the core) that holds `text`. `invoke` is an
;; invoke id or #f; with `show?` the buffer is shown in the selected window.
;; `package` (version 22, principals R64) is the package whose code makes it, or #f.
(define (create-buffer-message id invoke name text show? [package #f])
  (check 'create-buffer-message uint? "id" id)
  (check 'create-buffer-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'create-buffer-message string? "string?" name)
  (check 'create-buffer-message string? "string?" text)
  (check 'create-buffer-message (lambda (v) (or (not v) (string? v))) "package name or #f" package)
  `(create-buffer (id ,id) (invoke ,(or invoke '())) (name ,name) (text ,text)
                  (show ,(and show? #t)) ,@(if package `((package ,package)) '())))

;; The request with id `id`, sent next, is made in a chain for `principals` (version 22,
;; principals R66): code an invoke left behind that runs later. A notification.
(define (chain-message id principals)
  (check 'chain-message uint? "id" id)
  (check 'chain-message (lambda (v) (and (list? v) (andmap string? v))) "principals' names" principals)
  `(chain (id ,id) (principals ,@principals)))

;; Start `program` with `args` (strings) in `dir` (a string or #f for the editor's) with
;; `env` (a list of (name . value) string pairs) set on top of the editor's environment.
;; `invoke` is an invoke id or #f.
;; `package` (version 5) is the package asking, or #f.
(define (process-start-message id invoke program args dir env [package #f])
  (check 'process-start-message uint? "id" id)
  (check 'process-start-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'process-start-message string? "string?" program)
  (check 'process-start-message (lambda (v) (and (list? v) (andmap string? v))) "list of strings" args)
  (check 'process-start-message (lambda (v) (or (not v) (string? v))) "string or #f" dir)
  (check 'process-start-message
         (lambda (v) (and (list? v) (andmap (lambda (p) (and (pair? p) (string? (car p)) (string? (cdr p)))) v)))
         "list of (name . value) string pairs" env)
  (check 'process-start-message (lambda (v) (or (not v) (string? v))) "package name or #f" package)
  `(process-start (id ,id) (invoke ,(or invoke '())) (program ,program) (args ,args)
                  (dir ,(or dir '())) (env ,(for/list ([p (in-list env)]) (list (car p) (cdr p))))
                  ,@(if package `((package ,package)) '())))

;; A guard refused `package` access of `kind` ('net or 'file) to `target` (a host or a
;; path): a notification, so that the core can ask the owner (version 5).
(define (access-refused-message package kind target)
  (check 'access-refused-message string? "package name" package)
  (check 'access-refused-message (lambda (v) (memq v '(net file))) "net or file" kind)
  (check 'access-refused-message string? "string?" target)
  `(access-refused (package ,package) (kind ,kind) (target ,target)))

;; Write `data` (a string) to the standard input of process `process`.
;; `invoke` and `package` are who asks: a process is its starter's (processes.md R76).
(define (process-send-message id process data #:invoke [invoke #f] #:package [package #f])
  (check 'process-send-message uint? "id" id)
  (check 'process-send-message uint? "process id" process)
  (check 'process-send-message string? "string?" data)
  (check 'process-send-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'process-send-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(process-send (id ,id) (process ,process) (data ,data) ,@(if invoke `((invoke ,invoke)) '()) ,@(if package `((package ,package)) '())))

(define (process-close-message id process #:invoke [invoke #f] #:package [package #f])
  (check 'process-close-message uint? "id" id)
  (check 'process-close-message uint? "process id" process)
  (check 'process-close-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'process-close-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(process-close (id ,id) (process ,process) ,@(if invoke `((invoke ,invoke)) '()) ,@(if package `((package ,package)) '())))

;; A guarded package's file access the core makes for it (protocol 20, SEC-0150): `op` is
;; "read", "write", "append", "list" or "delete"; `data` the bytes to write as a Latin-1
;; string.
(define (file-message id op path #:data [data #f] #:invoke [invoke #f] #:package [package #f])
  (check 'file-message uint? "id" id)
  (check 'file-message (lambda (v) (member v '("read" "write" "append" "list" "delete"))) "file operation" op)
  (check 'file-message string? "string" path)
  (check 'file-message (lambda (v) (or (not v) (string? v))) "string or #f" data)
  (check 'file-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'file-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(file (id ,id) (op ,op) (path ,path)
         ,@(if data `((data ,data)) '())
         ,@(if invoke `((invoke ,invoke)) '())
         ,@(if package `((package ,package)) '())))

;; A page of the web the core fetches for the package whose code asks, under its `net`
;; grants (protocol 24, spec/security/broker.md#R79).
(define (net-message id url #:invoke [invoke #f] #:package [package #f])
  (check 'net-message uint? "id" id)
  (check 'net-message string? "string" url)
  (check 'net-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'net-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(net (id ,id) (url ,url)
        ,@(if invoke `((invoke ,invoke)) '())
        ,@(if package `((package ,package)) '())))

(define (process-kill-message id process #:invoke [invoke #f] #:package [package #f])
  (check 'process-kill-message uint? "id" id)
  (check 'process-kill-message uint? "process id" process)
  (check 'process-kill-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'process-kill-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(process-kill (id ,id) (process ,process) ,@(if invoke `((invoke ,invoke)) '()) ,@(if package `((package ,package)) '())))

;; Ask for `hook` messages for `event`. With `handler` (version 11, decision 0056) for that
;; handler alone: the runtime's id for it, its function's name and the file that added it.
(define (subscribe-message id event [handler #f] [function #f] [package #f] [buffer #f])
  (check 'subscribe-message uint? "id" id)
  (check 'subscribe-message string? "string?" event)
  (check 'subscribe-message (lambda (h) (or (not h) (uint? h))) "a handler id or #f" handler)
  (check 'subscribe-message (lambda (f) (or (not f) (string? f))) "a string or #f" function)
  (check 'subscribe-message (lambda (p) (or (not p) (string? p))) "a string or #f" package)
  `(subscribe (id ,id) (event ,event)
              ,@(if handler `((handler ,handler)) '())
              ,@(if function `((function ,function)) '())
              ,@(if package `((package ,package)) '())
              ,@(if buffer (begin (check 'subscribe-message uint? "a buffer id or #f" buffer)
                                  `((buffer ,buffer)))
                    '())))

;; Stop sending events to `handler` (version 11, `remove-hook`).
(define (unsubscribe-message id handler)
  (check 'unsubscribe-message uint? "id" id)
  (check 'unsubscribe-message uint? "a handler id" handler)
  `(unsubscribe (id ,id) (handler ,handler)))

;; `package` (version 5) is the package being loaded or whose command runs, or #f.
(define (define-command-message id name effect doc file line [package #f])
  (check 'define-command-message uint? "id" id)
  (check 'define-command-message string? "string?" name)
  (check 'define-command-message
         (lambda (v) (memq v '(pure local reversible external)))
         "effect class"
         effect)
  (check 'define-command-message string? "string?" doc)
  (check 'define-command-message string? "string?" file)
  (check 'define-command-message exact-positive-integer? "line" line)
  (check 'define-command-message (lambda (v) (or (not v) (string? v))) "package name or #f" package)
  `(define-command (id ,id) (name ,name) (effect ,effect) (doc ,doc) (source ,file ,line)
                   ,@(if package `((package ,package)) '())))


;; A package's manifest (version 9, decision 0050): `kind` is 'lisp or 'elisp, `depends`
;; the names of the packages it needs, `source` the loader's name for its file.
(define (define-package-message id name kind version description depends source)
  (check 'define-package-message uint? "id" id)
  (check 'define-package-message string? "string?" name)
  (check 'define-package-message (lambda (v) (memq v '(lisp elisp))) "'lisp or 'elisp" kind)
  (check 'define-package-message string? "string?" version)
  (check 'define-package-message string? "string?" description)
  (check 'define-package-message (lambda (v) (and (list? v) (andmap string? v)))
         "(listof string?)" depends)
  (check 'define-package-message string? "string?" source)
  `(define-package (id ,id) (name ,name) (kind ,kind) (version ,version)
                   (description ,description) (depends ,@depends) (source ,source)))

;; A setting the file being loaded defines (version 10, decision 0055): `type` is its type as
;; a datum (`int`, `(list-of string)`, `(choice "a" "b")`), `default` a value, `local?`
;; whether a buffer may have its own, `package` the loader's name for the file.
(define (define-setting-message id name type default doc local? file line [package #f])
  (check 'define-setting-message uint? "id" id)
  (check 'define-setting-message string? "string?" name)
  (check 'define-setting-message wire-datum? "a type datum" type)
  (check 'define-setting-message wire-value? "a value" default)
  (check 'define-setting-message string? "string?" doc)
  (check 'define-setting-message boolean? "boolean?" local?)
  (check 'define-setting-message string? "string?" file)
  (check 'define-setting-message exact-positive-integer? "line" line)
  (check 'define-setting-message (lambda (v) (or (not v) (string? v))) "package name or #f" package)
  `(define-setting (id ,id) (name ,name) (type ,type) (default ,default) (doc ,doc)
                   (local ,local?) (source ,file ,line)
                   ,@(if package `((package ,package)) '())))

;; A minor mode the file being loaded defines (version 11, decision 0057): the core makes its
;; command, its setting and its hook. `lighter` and `layer` are strings or #f.
;; `body?` and `init-value?` (version 16, decision 0123): the mode has a body, which the core
;; has `run-mode-body` run as part of the command that turns it on or off; a global mode is on
;; once it is defined.
(define (define-mode-message id name doc global? lighter layer file line [package #f]
                             #:body? [body? #f] #:init-value? [init-value? #f])
  (define (opt-string? v) (or (not v) (string? v)))
  (check 'define-mode-message uint? "id" id)
  (check 'define-mode-message string? "string?" name)
  (check 'define-mode-message string? "string?" doc)
  (check 'define-mode-message boolean? "boolean?" global?)
  (check 'define-mode-message opt-string? "string or #f" lighter)
  (check 'define-mode-message opt-string? "string or #f" layer)
  (check 'define-mode-message string? "string?" file)
  (check 'define-mode-message exact-positive-integer? "line" line)
  (check 'define-mode-message opt-string? "package name or #f" package)
  `(define-mode (id ,id) (name ,name) (doc ,doc) (global ,global?)
                (lighter ,(or lighter '())) (layer ,(or layer '())) (source ,file ,line)
                ,@(if package `((package ,package)) '())
                ,@(if body? '((body #t)) '())
                ,@(if init-value? '((init-value #t)) '())))

;; A major mode the file being loaded defines (version 13, decision 0061:
;; `define-derived-mode`). `parent` and `layer` are strings or #f.
(define (define-derived-mode-message id name parent doc mode-name layer file line [package #f]
                                     #:body? [body? #f])
  (define (opt-string? v) (or (not v) (string? v)))
  (check 'define-derived-mode-message uint? "id" id)
  (check 'define-derived-mode-message string? "string?" name)
  (check 'define-derived-mode-message opt-string? "string or #f" parent)
  (check 'define-derived-mode-message string? "string?" doc)
  (check 'define-derived-mode-message string? "string?" mode-name)
  (check 'define-derived-mode-message opt-string? "string or #f" layer)
  (check 'define-derived-mode-message string? "string?" file)
  (check 'define-derived-mode-message exact-positive-integer? "line" line)
  (check 'define-derived-mode-message opt-string? "package name or #f" package)
  `(define-derived-mode (id ,id) (name ,name) (parent ,(or parent '())) (doc ,doc)
                        (mode-name ,mode-name) (layer ,(or layer '())) (source ,file ,line)
                        ,@(if package `((package ,package)) '())
                        ,@(if body? '((body #t)) '())))

;; Advice on `name` (version 13, decision 0060): `kind` is 'command or 'function, `how` one
;; of Emacs's combinators without the colon; `handler` the runtime's id for the function;
;; `depth` Emacs's (version 14, decision 0077), sent when it is not 0.
(define advice-combinators
  '(around before after override before-while before-until after-while after-until
    filter-args filter-return))
;; Version 27 (decision 0185): `label`, Emacs's `name` property, and `source`, FILE:LINE.
(define (advise-message id name kind how handler [function #f] [package #f] #:depth [depth 0]
                        #:invoke [invoke #f] #:label [label #f] #:source [source #f])
  (check 'advise-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'advise-message uint? "id" id)
  (check 'advise-message string? "string?" name)
  (check 'advise-message (lambda (v) (memq v '(command function))) "command or function" kind)
  (check 'advise-message (lambda (v) (memq v advice-combinators)) "one of Emacs's combinators" how)
  (check 'advise-message (lambda (d) (and (exact-integer? d) (<= -100 d 100))) "a depth from -100 to 100" depth)
  (check 'advise-message uint? "a handler id" handler)
  (check 'advise-message (lambda (f) (or (not f) (string? f))) "a string or #f" function)
  (check 'advise-message (lambda (p) (or (not p) (string? p))) "a string or #f" package)
  (check 'advise-message (lambda (l) (or (not l) (string? l))) "a string or #f" label)
  (check 'advise-message (lambda (s) (or (not s) (string? s))) "a string or #f" source)
  `(advise (id ,id) (name ,name) (kind ,kind) (how ,how) (handler ,handler)
           ,@(if function `((function ,function)) '())
           ,@(if package `((package ,package)) '())
           ,@(if (zero? depth) '() `((depth ,depth)))
           ,@(if invoke `((invoke ,invoke)) '())
           ,@(if label `((label ,label)) '())
           ,@(if source `((source ,source)) '())))

;; Take advice back (version 13, `advice-remove`).
(define (unadvise-message id handler)
  (check 'unadvise-message uint? "id" id)
  (check 'unadvise-message uint? "a handler id" handler)
  `(unadvise (id ,id) (handler ,handler)))

;; `package`: the package whose code binds, #f for the owner's (spec/input/keymaps.md#R90).
(define (bind-key-message id layer key command [label #f] [package #f] #:invoke [invoke #f])
  (check 'bind-key-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'bind-key-message uint? "id" id)
  (check 'bind-key-message string? "string?" layer)
  (check 'bind-key-message string? "string?" key)
  (check 'bind-key-message string? "string?" command)
  (check 'bind-key-message (lambda (v) (or (not v) (string? v))) "string or #f" label)
  (check 'bind-key-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(bind-key (id ,id) (layer ,layer) (key ,key) (command ,command)
             ,@(if label `((label ,label)) '())
             ,@(if package `((package ,package)) '())
             ,@(if invoke `((invoke ,invoke)) '())))

;; Name the key sequence `key` of `layer` for which-key (version 6); a `label` of #f takes
;; the name away.
(define (label-key-message id layer key label [package #f] #:invoke [invoke #f])
  (check 'label-key-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'label-key-message uint? "id" id)
  (check 'label-key-message string? "string?" layer)
  (check 'label-key-message string? "string?" key)
  (check 'label-key-message (lambda (v) (or (not v) (string? v))) "string or #f" label)
  (check 'label-key-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(label-key (id ,id) (layer ,layer) (key ,key) (label ,(or label '()))
              ,@(if package `((package ,package)) '())
              ,@(if invoke `((invoke ,invoke)) '())))

;; Define a face (version 18): its name, doc and the face it inherits; each colour a list of
;; none, one or two strings; italic and bold #t, #f or 'unset (left out).
(define (define-face-message id name doc inherit foreground background italic bold
                             [package #f])
  (check 'define-face-message uint? "id" id)
  (check 'define-face-message string? "string?" name)
  (check 'define-face-message string? "string?" doc)
  (check 'define-face-message (lambda (v) (or (not v) (string? v))) "string or #f" inherit)
  (define (colors? v) (and (list? v) (<= (length v) 2) (andmap string? v)))
  (check 'define-face-message colors? "a list of at most two strings" foreground)
  (check 'define-face-message colors? "a list of at most two strings" background)
  (define (flag? v) (or (boolean? v) (eq? v 'unset)))
  (check 'define-face-message flag? "#t, #f or 'unset" italic)
  (check 'define-face-message flag? "#t, #f or 'unset" bold)
  (check 'define-face-message (lambda (v) (or (not v) (string? v))) "package name or #f" package)
  `(define-face (id ,id) (name ,name) (doc ,doc)
                ,@(if package `((package ,package)) '())
                ,@(if inherit `((inherit ,inherit)) '())
                ,@(if (null? foreground) '() `((foreground ,@foreground)))
                ,@(if (null? background) '() `((background ,@background)))
                ,@(if (eq? italic 'unset) '() `((italic ,italic)))
                ,@(if (eq? bold 'unset) '() `((bold ,bold)))))

;; Remove the binding of `key` in `layer` (version 8), so that what is under it applies.
(define (unbind-key-message id layer key [package #f] #:invoke [invoke #f])
  (check 'unbind-key-message (lambda (v) (or (not v) (uint? v))) "invoke id or #f" invoke)
  (check 'unbind-key-message uint? "id" id)
  (check 'unbind-key-message string? "string?" layer)
  (check 'unbind-key-message string? "string?" key)
  (check 'unbind-key-message (lambda (v) (or (not v) (string? v))) "string or #f" package)
  `(unbind-key (id ,id) (layer ,layer) (key ,key)
               ,@(if package `((package ,package)) '())
               ,@(if invoke `((invoke ,invoke)) '())))

;; A line for the echo area and *Messages* (version 6): a notification.
;; With `echo?` #f (version 16) the line goes to *Messages* only.
(define (message-message text #:echo? [echo? #t])
  (check 'message-message string? "string?" text)
  (if echo?
      `(message (text ,text))
      `(message (text ,text) (echo #f))))

(define (gc-pause-message us major?)
  (check 'gc-pause-message uint? "microseconds" us)
  `(gc-pause (us ,us) (major ,(and major? #t))))

;; The package `load-package` named has loaded, or failed to with `kind` and `message`
;; (version 13, decision 0065): a notification.
(define (package-loaded-message name [kind #f] [message #f])
  (check 'package-loaded-message string? "string?" name)
  (if kind
      `(package-loaded (name ,name) (error ,kind ,message))
      `(package-loaded (name ,name) (ok))))

;; ---------------------------------------------------------------------------------------------
;; Core -> Lisp messages

(struct welcome (protocol) #:transparent)
;; `prefix-arg` is an integer or #f. `point-max` and `rev` are the buffer's length and
;; revision when the invoke was sent; `focus` is the focused node. `request` is the id of
;; the `run-command` request this invoke serves, or #f for an invoke from a key.
;; `advice` (version 13) lists the advice to run around the command, outermost first: the
;; runtime's handler ids, empty when the command runs as defined.
;; `chain` (version 22, principals R62, R66) is the principals other than the owner the
;; invoke runs for, its own first: what its code leaves behind keeps them.
;; `function` (version 26, decision 0184) is #t when `command` names a function of the
;; registry this runtime defined, to call with `args`, whose value `done` carries; '()
;; (the auto value) otherwise. Test it with `invoke-calls-function?`.
(struct invoke (id command args buffer point prefix-arg deadline-ms point-max rev focus request
                   advice [chain #:auto #:mutable] [function #:auto #:mutable])
  #:transparent #:auto-value '())
(define (invoke-calls-function? inv) (eq? (invoke-function inv) #t))
;; `ok?` true: `value` is the result. Otherwise `kind` and `message` describe the error.
(struct reply (id ok? value kind message) #:transparent)
;; A logged transaction. `buffer` is a buffer id, or #f when the nodes that changed are in no
;; buffer's document. `kind` is 'edit, 'undo or 'redo. `changes` counts changes to text and
;; properties. `tree` lists the tree changes: (inserted NODE PARENT), (removed NODE PARENT),
;; (moved NODE PARENT), (attr NODE "name").
;; `handlers` (version 11) lists the handlers to run, or is #f: every handler of the event.
;; `run` (version 16, decision 0121) is #f, or the invoke the handlers run as and the buffer
;; current while they do: (cons INVOKE BUFFER). `place` is #f, or that buffer's point,
;; point-max and revision when the core sent the hook, (list POINT POINT-MAX REV): optional
;; fields a core may send with `run`.
(struct hook (event buffer rev source changes kind tree handlers
                    [run #:auto #:mutable] [place #:auto #:mutable])
  #:transparent #:auto-value #f)
;; A named event (version 11, decision 0056): run `handlers` with `args`, as `run`.
(struct named-hook (event handlers args [run #:auto #:mutable] [place #:auto #:mutable])
  #:transparent #:auto-value #f)
;; The core asks that invoke `id` be stopped.
(struct cancel (id) #:transparent)
;; `stream` is 'stdout or 'stderr; `code` is an integer, or #f when a signal ended the process.
(struct process-output (process stream data) #:transparent)
(struct process-exit (process code) #:transparent)
;; The owner granted `package` access of `kind` ('net or 'file) to `target`; for good if
;; `always?` (version 5).
(struct grant (package kind target always?) #:transparent)
;; The global value of setting `name`, which the runtime defined, is `value` now (version 10).
(struct setting (name value) #:transparent)
;; The runtime's advice that does not run now, its file's package being disabled (version 13).
(struct advice-state (inactive) #:transparent)
;; Load the package `name` that use-package fetched (version 13, decision 0065): `main` in
;; `dir`, reading only the files `files` lists, a list of (path sha256) relative to `dir`;
;; `grants` are its network and file grants as (kind target), kind 'net or 'file.
(struct load-package (name dir main files grants) #:transparent)
;; Package `name` loaded in the sandbox: run the #:config this runtime holds (version 20).
(struct run-config (name) #:transparent)
;; A message with a tag this version does not know. Receivers ignore it.
(struct unknown-message (tag datum) #:transparent)

;; The tag of a message datum, or #f if the datum is not shaped like a message.
(define (message-tag datum)
  (and (pair? datum) (symbol? (car datum)) (list? datum) (car datum)))

;; The values of field `name` in a message (or in any `(tag (name value ...) ...)` list), or #f
;; if the field is absent. The first occurrence wins.
(define (message-field datum name)
  (for/first ([f (in-list (cdr datum))]
              #:when (and (pair? f) (eq? (car f) name)))
    (cdr f)))

(define (decode-core-message datum)
  (define tag (message-tag datum))
  (define (malformed fmt . args)
    (define id
      (and tag
           (let ([v (message-field datum 'id)])
             (and v (pair? v) (null? (cdr v)) (uint? (car v)) (car v)))))
    (raise (exn:fail:wire:malformed
            (format "wire: malformed ~a: ~a" (or tag "message") (apply format fmt args))
            (current-continuation-marks)
            tag
            id)))
  (unless tag (malformed "not a list starting with a symbol"))
  (for ([f (in-list (cdr datum))])
    (unless (and (pair? f) (symbol? (car f)))
      (malformed "field is not (name value ...)")))
  (define (get from name)
    (or (message-field from name) (malformed "missing field ~a" name)))
  (define (one from name)
    (define vs (get from name))
    (unless (and (pair? vs) (null? (cdr vs)))
      (malformed "field ~a expects 1 value" name))
    (car vs))
  (define (typed from name pred what)
    (define v (one from name))
    (unless (pred v) (malformed "field ~a must be ~a" name what))
    v)
  (define (uint-field from name) (typed from name uint? "a non-negative integer"))
  (define (string-field from name) (typed from name string? "a string"))
  (define (decode-named-hook)
    (define handlers (get datum 'handlers))
    (unless (andmap uint? handlers) (malformed "field handlers must be handler ids"))
    (define args (get datum 'args))
    (unless (wire-value? args) (malformed "field args must be values"))
    (define h (named-hook (string-field datum 'event) handlers args))
    (set-named-hook-run! h (decode-run))
    (set-named-hook-place! h (decode-place))
    h)
  ;; The invoke a hook's functions run as and their current buffer (version 16).
  (define (decode-run)
    (and (message-field datum 'invoke)
         (cons (uint-field datum 'invoke) (uint-field datum 'buffer))))
  ;; That buffer's point, point-max and revision, when the core sent them.
  (define (decode-place)
    (and (message-field datum 'invoke)
         (message-field datum 'point)
         (message-field datum 'point-max)
         (message-field datum 'rev)
         (list (uint-field datum 'point) (uint-field datum 'point-max) (uint-field datum 'rev))))
  (define (decode-change-hook)
    (define txn (cons 'txn (get datum 'txn)))
    (for ([f (in-list (cdr txn))])
      (unless (and (pair? f) (symbol? (car f)))
        (malformed "txn field is not (name value ...)")))
    (define source (string-field txn 'source))
    ;; "disk" from version 19: the text came from the buffer's file (FILES-0016).
    (unless (member source '("user" "native" "lisp" "disk"))
      (malformed "unknown txn source ~s" source))
    (define buffer (one txn 'buffer))
    (unless (or (null? buffer) (uint? buffer))
      (malformed "field buffer must be a buffer id or ()"))
    (define kind (one txn 'kind))
    (unless (memq kind '(edit undo redo)) (malformed "unknown txn kind ~s" kind))
    (define tree (get txn 'tree))
    (for ([t (in-list tree)])
      (unless (and (list? t)
                   (= (length t) 3)
                   (uint? (cadr t))
                   (case (car t)
                     [(inserted removed moved) (uint? (caddr t))]
                     [(attr) (string? (caddr t))]
                     [else #f]))
        (malformed "ill-formed tree change ~s" t)))
    (define h
      (hook (string-field datum 'event)
            (if (null? buffer) #f buffer)
            (uint-field txn 'rev)
            source
            (uint-field txn 'changes)
            kind
            tree
            (let ([handlers (message-field datum 'handlers)])
              (unless (or (not handlers) (andmap uint? handlers))
                (malformed "field handlers must be handler ids"))
              handlers)))
    (set-hook-run! h (decode-run))
    (set-hook-place! h (decode-place))
    h)

  (case tag
    [(welcome) (welcome (typed datum 'protocol exact-integer? "an integer"))]
    [(invoke)
     (define args (one datum 'args))
     (unless (wire-value? args) (malformed "field args must be a list of values"))
     (unless (list? args) (malformed "field args must be a list"))
     (define prefix (one datum 'prefix-arg))
     (unless (or (null? prefix) (exact-integer? prefix))
       (malformed "field prefix-arg must be an integer or ()"))
     (define advice (or (message-field datum 'advice) '()))
     (unless (andmap uint? advice) (malformed "field advice must be handler ids"))
     (define chain (or (message-field datum 'chain) '()))
     (unless (andmap string? chain) (malformed "field chain must be principals' names"))
     (define inv
      (invoke (uint-field datum 'id)
             (string-field datum 'command)
             args
             (uint-field datum 'buffer)
             (uint-field datum 'point)
             (if (null? prefix) #f prefix)
             (uint-field datum 'deadline-ms)
             (uint-field datum 'point-max)
             (uint-field datum 'rev)
             (uint-field datum 'focus)
             (cond
               [(message-field datum 'request)
                (define request (one datum 'request))
                (unless (or (null? request) (uint? request))
                  (malformed "field request must be a request id or ()"))
                (if (null? request) #f request)]
               [else #f])
             advice))
     (set-invoke-chain! inv chain)
     (define function (message-field datum 'function))
     (when function
       (unless (and (pair? function) (null? (cdr function)) (boolean? (car function)))
         (malformed "field function must be #t or #f"))
       (set-invoke-function! inv (car function)))
     inv]
    [(advice-state)
     (define inactive (get datum 'inactive))
     (unless (andmap uint? inactive) (malformed "field inactive must be handler ids"))
     (advice-state inactive)]
    [(cancel) (cancel (uint-field datum 'id))]
    [(process-output)
     (define stream (one datum 'stream))
     (unless (memq stream '(stdout stderr)) (malformed "field stream must be stdout or stderr"))
     (process-output (uint-field datum 'process) stream (string-field datum 'data))]
    [(process-exit)
     (define code (one datum 'code))
     (unless (or (null? code) (exact-integer? code))
       (malformed "field code must be an integer or ()"))
     (process-exit (uint-field datum 'process) (if (null? code) #f code))]
    [(grant)
     (define kind (one datum 'kind))
     (unless (memq kind '(net file process)) (malformed "field kind must be net, file or process"))
     (define always (one datum 'always))
     (unless (boolean? always) (malformed "field always must be a boolean"))
     (grant (string-field datum 'package) kind (string-field datum 'target) always)]
    [(load-package)
     (define (pairs name)
       (define vs (get datum name))
       (unless (andmap (lambda (p) (and (list? p) (= (length p) 2) (andmap string? p))) vs)
         (malformed "field ~a must hold pairs of strings" name))
       vs)
     (define grants
       (for/list ([g (in-list (pairs 'grants))])
         (define kind (string->symbol (car g)))
         (unless (memq kind '(net file)) (malformed "a grant's kind must be net or file"))
         (list kind (cadr g))))
     (load-package (string-field datum 'name) (string-field datum 'dir)
                   (string-field datum 'main) (pairs 'files) grants)]
    [(run-config) (run-config (string-field datum 'name))]
    [(setting)
     (define value (one datum 'value))
     (unless (wire-value? value) (malformed "field value must be a value"))
     (setting (string-field datum 'name) value)]
    [(reply)
     (define id (uint-field datum 'id))
     (cond
       [(message-field datum 'ok)
        => (lambda (vs)
             (unless (and (pair? vs) (null? (cdr vs)) (wire-value? (car vs)))
               (malformed "field ok expects 1 value"))
             (reply id #t (car vs) #f #f))]
       [(message-field datum 'error)
        => (lambda (vs)
             (unless (and (= (length vs) 2) (andmap string? vs))
               (malformed "field error expects a kind and a message"))
             (reply id #f #f (car vs) (cadr vs)))]
       [else (malformed "missing field ok or error")])]
    [(hook)
     (if (not (message-field datum 'txn))
         (decode-named-hook)
         (decode-change-hook))]
    [else (unknown-message tag datum)]))
