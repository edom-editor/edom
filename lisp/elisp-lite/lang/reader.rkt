#lang racket/base
;; Reader for `#lang elisp-lite`.
;;
;; The module body is Elisp source. It is kept as text and evaluated form by form when the
;; module is instantiated, because Elisp macros defined by one form (or by a library the file
;; loads) must exist before the next form is expanded.

(require racket/port)

(provide (rename-out [el-module-read read]
                     [el-module-read-syntax read-syntax]))

(define (el-module-read in)
  (syntax->datum (el-module-read-syntax #f in)))

(define (el-module-read-syntax src in)
  (define-values (line _col _pos) (port-next-location in))
  (define text (port->string in))
  (define name
    (cond [(path? src)
           (define-values (_base file _dir?) (split-path src))
           (string->symbol (path->string (path-replace-extension file #"")))]
          [else 'elisp-module]))
  (datum->syntax
   #f
   `(module ,name racket/base
      (require elisp-lite/main)
      ;; An empty test submodule, so `raco test` does not run the Elisp as a test.
      (module test racket/base)
      ;; Evaluate the module's Elisp again, e.g. to re-register its commands and bindings.
      (provide elisp-lite-reload!)
      (define (elisp-lite-reload!)
        (el-run-module ,text
                       (variable-reference->module-source (#%variable-reference))
                       ,(or line 1)))
      (elisp-lite-reload!))))

(module+ test
  (require rackunit)
  (define form (el-module-read (open-input-string "(defun f () 1)")))
  (check-equal? (car form) 'module)
  (check-equal? (caddr form) 'racket/base))
