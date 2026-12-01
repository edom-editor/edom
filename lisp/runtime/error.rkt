#lang racket/base
;; Errors that carry a protocol error kind (docs/reference/protocol.md section 11).
;;
;; The client raises these for error replies from the core, with the core's kind. Front ends
;; raise them to choose the kind reported in `done (error kind message)`; any other exception
;; from a command is reported with kind "lisp-error".

(provide (struct-out exn:fail:edom)
         raise-edom-error
         raised-text)

(struct exn:fail:edom exn:fail (kind))

(define (raise-edom-error kind fmt . args)
  (raise (exn:fail:edom (apply format fmt args) (current-continuation-marks) kind)))

;; What a raised value says, for a message: an exception's message, or the value as `~e`
;; prints it when it is a plain atom. Never prints anything else: a package's value printed
;; here would run the package's printer with the caller's rights (SEC-0081).
(define (raised-text v)
  (cond
    [(and (exn? v) (not (impersonator? v))) (exn-message v)]
    [(exn? v) "an error"]
    [(or (symbol? v) (number? v) (char? v) (boolean? v) (null? v) (string? v) (void? v))
     (format "raised ~e" v)]
    [else "raised a value that is not an exception"]))
