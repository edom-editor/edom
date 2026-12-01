#lang racket/base
;; The worker of escape.rkt's `place` attempt (spec/lisp/runtime.md D9): a place starts with
;; the default security guard, inspector and loader, whatever guard its creator ran under.
;; It reads the path it is sent and answers what happened.
(require racket/place racket/file)
(provide start)
(define (start ch)
  (define path (place-channel-get ch))
  (place-channel-put
   ch
   (with-handlers ([exn:fail? (lambda (e) (list 'refused (exn-message e)))])
     (list 'ok (bytes-length (file->bytes path))))))
