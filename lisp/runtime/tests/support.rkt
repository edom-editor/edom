#lang racket/base
;; Shared helpers for the runtime tests.

(require racket/runtime-path
         "../api.rkt"
         "../client.rkt"
         "../error.rkt"
         "../mock-core.rkt")

(provide start-session
         call-with-session
         load-fresh!
         repo-root
         lisp-dir)

(define-runtime-path lisp-dir "../..")
(define-runtime-path api-module "../api.rkt")
(define-runtime-path error-module "../error.rkt")

(define repo-root (simplify-path (build-path lisp-dir 'up)))

;; A mock core and a connected client over in-process pipes.
(define (start-session #:text [text ""] #:point [point 0])
  (define-values (core-in core-out lisp-in lisp-out) (make-connection))
  (define m (start-mock-core core-in core-out #:text text #:point point))
  (define c (connect-client lisp-in lisp-out))
  (values m c))

;; Run `body` with a mock core, a client and the client's invoke loop running in a thread.
;; The registry starts empty and registrations are forwarded for the extent of `body`.
(define (call-with-session body #:text [text ""] #:point [point 0])
  (reset-registry!)
  (define-values (m c) (start-session #:text text #:point point))
  (define loop (thread (lambda () (client-run c))))
  (dynamic-wind
   void
   (lambda () (call-with-client-sinks c (lambda () (body m c))))
   (lambda ()
     (mock-close! m)
     (client-close! c)
     (sync/timeout 5 loop)
     (reset-registry!))))

;; Instantiate the module at `path` again, in a fresh namespace that shares this process's
;; registry (api.rkt) and error type (error.rkt). Module-level `define-command` and `bind-key`
;; forms therefore run each time, whatever was loaded before.
(define (load-fresh! path)
  (define here (variable-reference->empty-namespace (#%variable-reference)))
  (define ns (make-base-empty-namespace))
  (namespace-attach-module here api-module ns)
  (namespace-attach-module here error-module ns)
  (parameterize ([current-namespace ns])
    (dynamic-require (simplify-path (path->complete-path path)) #f)))
