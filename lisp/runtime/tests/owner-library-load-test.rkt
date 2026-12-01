#lang racket/base
;; A relative `load` in a library the owner approved is resolved against the load path and
;; the library's own directory, never the runtime's current directory, whose files no one
;; approved (spec/security/principals.md#R93, D62).

(require file/sha1
         racket/file
         rackunit
         runtime/package)

(define elisp-package-load (dynamic-require 'elisp-lite/package 'elisp-package-load))
(define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))

(define (write-file! path text)
  (call-with-output-file path (lambda (o) (void (write-string text o))) #:exists 'truncate))

(define (sha path) (bytes->hex-string (call-with-input-file path sha256-bytes)))

;; The runtime's current directory, holding a `helper.el` no one approved.
(define cwd (make-temporary-file "edom-d62-cwd-~a" 'directory))
(write-file! (build-path cwd "helper.el") "(setq edom-d62-got \"the current directory's\")\n")

;; Load the library `main.el` of a new directory, its other files `extra` ((NAME TEXT) ...),
;; as the owner approved all of them, from `cwd`: what `edom-d62-got` is after, or the
;; error's message.
(define (load-approved main-text extra)
  (define dir (make-temporary-file "edom-d62-lib-~a" 'directory))
  (define main (build-path dir "d62lib.el"))
  (write-file! main main-text)
  (for ([e (in-list extra)]) (write-file! (build-path dir (car e)) (cadr e)))
  (define files
    (for/list ([f (in-list (cons "d62lib.el" (map car extra)))])
      (define p (build-path dir f))
      (list (path->string p) (sha p))))
  (el-eval-string "(setq edom-d62-got nil)")
  (with-handlers ([exn:fail? exn-message])
    (parameterize ([current-directory cwd])
      (call-with-owner-library
       files
       (lambda () (elisp-package-load main #:owner (format "d62-~a" (length extra))))))
    (el-eval-string "edom-d62-got")))

; spec: security/principals#R93
(test-case "a relative load finds the library's own file, not the current directory's"
  (check-equal? (load-approved "(load \"helper.el\")\n(provide 'd62lib)\n"
                               (list (list "helper.el" "(setq edom-d62-got \"the library's\")\n")))
                "the library's"))

; spec: security/principals#R93
(test-case "a relative load the library does not hold is not looked for in the current directory"
  (define got (load-approved "(load \"helper.el\")\n(provide 'd62lib)\n" '()))
  (check-not-equal? got "the current directory's")
  (check-regexp-match #rx"Cannot open load file|helper" (format "~a" got)))

; spec: security/principals#R93
(test-case "a relative load with noerror does not reach the current directory either"
  (check-equal? (load-approved "(load \"helper.el\" t)\n(provide 'd62lib)\n" '()) '()))

; spec: security/principals#R93
(test-case "a relative load the library makes later does not run the current directory's file"
  (check-equal? (load-approved "(defun edom-d62-later () (load \"helper.el\" t))\n(provide 'd62lib)\n"
                               '())
                '())
  (define later
    (with-handlers ([exn:fail? exn-message])
      (parameterize ([current-directory cwd])
        (el-eval-string "(progn (edom-d62-later) edom-d62-got)"))))
  (check-not-equal? later "the current directory's"))
