#lang racket/base
;; How source files are named in `define-command` (docs/reference/protocol.md section 7): relative to the
;; repository root with "/" separators when the file is inside it, else absolute. Shared by the
;; front ends so every command reports its source the same way.

(require racket/list
         (only-in racket/path normalize-path)
         racket/string)

(provide (protect-out repository-root
         source-file-string
         note-form!
         noted-form
         forget-noted-form!))

;; The top-level form of a control-Lisp module that runs now, as (FILE . LINE): the module
;; language notes each before it runs it, so that an error in an init file without a
;; source location of its own can still be said with its line (decision 0035).
(define last-form #f)
(define (note-form! file line) (set! last-form (cons file line)))
(define (noted-form) last-form)
(define (forget-noted-form!) (set! last-form #f))

;; EDOM_ROOT when set, else the directory that contains the `lisp/` directory this file lives
;; in (<root>/lisp/runtime/source-path.rkt).
(define located-root
  (let ([here (variable-reference->module-source (#%variable-reference))])
    (and (path? here)
         (simplify-path (build-path here 'up 'up 'up)))))

(define (repository-root)
  (define env (getenv "EDOM_ROOT"))
  (cond
    [(and env (not (string=? env "")))
     (simplify-path (path->complete-path (string->path env)))]
    [else located-root]))

;; `file` as a "/"-separated path relative to `root`, or #f if it is not inside `root`.
(define (path-inside root file)
  (define r (explode-path root))
  (define f (explode-path file))
  (and (> (length f) (length r))
       (equal? (take f (length r)) r)
       (string-join (map path->string (drop f (length r))) "/")))

;; The runtime's own security guard, as this module was instantiated under it.
(define runtime-guard (current-security-guard))

;; `file` is a path or a string. Symbolic links are resolved only if the plain comparison
;; fails. Resolving them looks at every directory up to `/`, which is only naming, not
;; reading a file: it is done under the runtime's guard, not the guard of a package whose
;; code asks (a `define-command` or `define-package` of a guarded package), which would
;; refuse `/` and ask the owner for files it never wanted.
(define (source-file-string file)
  (define root (repository-root))
  (define complete (simplify-path (path->complete-path file)))
  (define (resolved p)
    (parameterize ([current-security-guard runtime-guard])
      (with-handlers ([exn:fail? (lambda (e) p)]) (normalize-path p))))
  (or (and root
           (or (path-inside root complete)
               (path-inside (resolved root) (resolved complete))))
      (path->string complete)))

(module+ test
  (require rackunit)
  (define root (repository-root))
  (check-equal? (source-file-string (build-path root "lisp" "init" "commands.rkt"))
                "lisp/init/commands.rkt")
  (check-equal? (source-file-string (path->string (build-path root "a.el"))) "a.el")
  (check-equal? (source-file-string "/nonexistent-elsewhere/x.el") "/nonexistent-elsewhere/x.el"))
