#lang racket/base
;; Remote control's eval method: the Lisp half (decision 0070; the core half is
;; core/src/remote_control.rs).
;;
;; The core runs `remote-control-eval` with (SERIAL NONCE CODE CAPABILITIES) for a client's
;; `eval` request. The code is read as the control Lisp (no `#lang`, no `#reader`) and
;; evaluated in a namespace of its own, which lives as long as the runtime (what one request
;; defines the next sees) and is not the owner's (`eval-region`'s). It runs as the principal
;; `remote-control`, never as the owner:
;;
;; - under the runtime's guard (runtime/package.rkt): no files but the Racket
;;   installation's, no network, no programs of its own, no protected exports; with what the
;;   owner granted: `network` and `files` from `remote-control-grants` (CAPABILITIES), and
;;   hosts and directories they allowed when asked;
;; - confined: it may not define commands, keys, hooks, settings, modes or packages, so it
;;   leaves nothing that would run later with anyone's rights;
;; - its processes are the principal's, which the core allows only what the owner granted
;;   (`processes`, or a program allowed when asked);
;; - the command is declared `external`, for the processes its grants allow, but the core
;;   holds what it runs with `run-command` to `reversible` unless the owner granted
;;   `external`, and never lets it change remote control's own settings;
;; - on a thread of its own under a custodian with a memory limit: threads it starts end
;;   with it, and `exit` does not end the runtime.
;;
;; The value is printed as the REPL prints it and sent back with what the code printed,
;; through the core's `remote-control-answer` and the nonce the core gave.

(require racket/list
         racket/string
         runtime/api
         runtime/client
         runtime/error
         runtime/package
         runtime/source-path
         runtime/wire)

(provide (protect-out remote-eval-text))

(define here (source-file-string (variable-reference->module-source (#%variable-reference))))

;; The principal (core: edom_core::REMOTE_CONTROL).
(define principal "remote-control")

;; The most memory one evaluation may hold.
(define memory-limit (* 256 1024 1024))

;; The longest value and output sent back.
(define max-shown (* 256 1024))

(define-namespace-anchor anchor)

(define the-namespace #f)

(define (remote-namespace)
  (unless the-namespace
    (define ns (namespace-anchor->empty-namespace anchor))
    (parameterize ([current-namespace ns])
      (namespace-require 'control))
    (set! the-namespace ns))
  the-namespace)

(define (clip text)
  (if (> (string-length text) max-shown)
      (string-append (substring text 0 max-shown) "...")
      text))

;; Every form of `text`, as syntax.
(define (read-forms text)
  (define in (open-input-string text))
  (port-count-lines! in)
  (parameterize ([read-accept-reader #f]
                 [read-accept-lang #f])
    (let loop ([forms '()])
      (define stx (read-syntax 'remote in))
      (if (eof-object? stx)
          (reverse forms)
          (loop (cons stx forms))))))

;; No file is required by the client's code: the control Lisp's `require` takes sibling
;; files, and the client's code has no directory.
(define (refusing-resolver base)
  (case-lambda
    [(r ns) (base r ns)]
    [(mp source stx load?)
     (when (and (not source) (or (string? mp) (path? mp) (and (pair? mp) (memq (car mp) '(file submod)))))
       (error 'require "remote control's code requires no files, not ~a" mp))
     (base mp source stx load?)]))

(define (error-text e)
  (define message (raised-text e))
  (regexp-replace #rx"^remote:[0-9]+:[0-9]+: " message ""))

(define (error-line e at)
  (or (and (exn:srclocs? e)
           (for/first ([loc (in-list ((exn:srclocs-accessor e) e))]
                       #:when (and (eq? (srcloc-source loc) 'remote) (srcloc-line loc)))
             (srcloc-line loc)))
      at))

;; The values of the last form, as the REPL prints them. Called as the principal.
(define (values-text result)
  (string->immutable-string
   (cond
     [(null? result) "no values"]
     [(andmap void? result) "#<void>"]
     [else (string-join (for/list ([v (in-list result)]) (format "~v" v)) " ")])))

;; The blanket grants of `capabilities` (strings), for the guard.
(define (blankets capabilities)
  (append (if (member "network" capabilities) '(net) '())
          (if (member "files" capabilities) '(file) '())))

;; Evaluate `text` as the principal and return (values VALUE OUTPUT), the value printed.
;; Raises exn:fail:edom with kind "eval-error", the line and the message, when it fails.
(define (remote-eval-text text [capabilities '()])
  (define at 1)
  (define (fail e)
    (raise (exn:fail:edom (format "remote:~a: ~a" (error-line e at) (error-text e))
                          (current-continuation-marks)
                          "eval-error")))
  (define forms (with-handlers ([(lambda (v) (not (exn:break? v))) fail]) (read-forms text)))
  (when (null? forms)
    (raise-edom-error "eval-error" "remote:1: nothing to evaluate"))
  (define ns (remote-namespace))
  (confine-principal! principal)
  (define out (open-output-string))
  (define custodian (make-custodian))
  (with-handlers ([exn:fail:unsupported? void])
    (custodian-limit-memory custodian memory-limit custodian))
  ;; The value is printed on the principal's thread, under its guard (SEC-0081): a value it
  ;; made may print itself with its own code, which must not run as the owner.
  (define value
    (with-handlers ([(lambda (v) (not (exn:break? v))) fail])
      (dynamic-wind
       void
       (lambda ()
         (call-as-package
          principal
          #:custodian custodian
          (lambda ()
            (parameterize ([current-namespace ns]
                           [current-blanket-access (blankets capabilities)]
                           [current-output-port out]
                           [current-error-port out]
                           [current-load-relative-directory #f]
                           [exit-handler
                            (lambda (_) (error 'exit "remote control's code may not end the runtime"))]
                           [current-module-name-resolver
                            (refusing-resolver (current-module-name-resolver))]
                           ;; Set inside, a sink or a backend is the evaluation's own.
                           [current-command-sink (current-command-sink)]
                           [current-binding-sink (current-binding-sink)]
                           [current-label-sink (current-label-sink)]
                           [current-hook-sink (current-hook-sink)]
                           [current-unhook-sink (current-unhook-sink)]
                           [current-setting-sink (current-setting-sink)]
                           [current-mode-sink (current-mode-sink)]
                           [current-package-sink (current-package-sink)]
                           [current-message-sink (current-message-sink)]
                           [current-process-backend (current-process-backend)]
                           [current-core-backend (current-core-backend)]
                           [current-buffer-backend (current-buffer-backend)]
                           [current-tree-backend (current-tree-backend)])
              (values-text
               (for/last ([stx (in-list forms)])
                 (set! at (or (syntax-line stx) at))
                 (call-with-values (lambda () (eval (namespace-syntax-introduce stx))) list)))))))
       (lambda () (custodian-shutdown-all custodian)))))
  (unless (string? value)
    (raise-edom-error "eval-error" "remote:~a: the value could not be printed" at))
  (values (clip value) (clip (get-output-string out))))

;; Whether the running invoke serves a Lisp command's `run-command`.
(define (for-a-lisp-command?)
  (define inv (current-invoke))
  (and inv (let ([r (invoke-request inv)]) (and r (not (null? r))))))

(define (remote-control-eval)
  ;; Only the core starts it, for a client: a Lisp command may not have code evaluated as
  ;; this principal (and so with its grants).
  (when (for-a-lisp-command?)
    (raise-edom-error "effect-denied"
                      "remote-control-eval runs only for remote control, not for a Lisp command"))
  (define args (current-invoke-args))
  (unless (and (= (length args) 4)
               (exact-nonnegative-integer? (first args))
               (string? (second args))
               (string? (third args))
               (and (list? (fourth args)) (andmap string? (fourth args))))
    (raise-edom-error "bad-input"
                      "remote-control-eval takes a request, its nonce, the code and the capabilities; remote control runs it"))
  (define-values (value output) (remote-eval-text (third args) (fourth args)))
  (run-command "remote-control-answer" (first args) (second args) value output))

(register-command! "remote-control-eval" 'external
                   "Evaluate a remote-control client's code as the principal remote-control, under its grants. Remote control runs it for the eval method; it is not run by itself."
                   here 1 remote-control-eval)
