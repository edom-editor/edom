#lang racket/base
;; Dynamic binding across guarded packages (elisp-lite.md, C-05 and C-24): a binding is on
;; the symbol's one cell, and a guarded package's code runs on a thread of its own while
;; its caller waits, so each side sees the other's binding, and every binding is undone on
;; the way out, whichever thread made it.

(require racket/file
         rackunit
         runtime/package)

(define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))

(define el-dir (make-temporary-file "edom-dynamic-~a" 'directory))

;; Load `text` as the guarded Elisp package FILE; its error message, or #f.
(define (el-package file text)
  (define f (build-path el-dir file))
  (with-output-to-file f (lambda () (void (write-string text))) #:exists 'truncate)
  (with-handlers ([exn:fail? exn-message]) (load-package! f) #f))

(void (el-eval-string "(defvar edom-dyn-v 'global)"))
(check-false
 (el-package "dyn-pkg.el"
             (string-append
              "(defun edom-dyn-read () edom-dyn-v)\n"
              "(defun edom-dyn-bind (f) (let ((edom-dyn-v 'package)) (funcall f)))\n"
              "(defun edom-dyn-fail () (let ((edom-dyn-v 'package)) (error \"fails\")))\n"
              "(defun edom-dyn-throw () (let ((edom-dyn-v 'package)) (throw 'edom-dyn-tag edom-dyn-v)))\n"
              "(defun edom-dyn-match () (string-match \"b\" \"abc\"))\n"
              "(provide 'dyn-pkg)\n")))

; spec: lisp/elisp-lite#R96
(test-case "a guarded package's code sees the owner's dynamic binding, and the owner its"
  (check-equal? (el-eval-string "(let ((edom-dyn-v 'owner)) (edom-dyn-read))") 'owner)
  (check-equal? (el-eval-string "(edom-dyn-read)") 'global)
  (check-equal? (el-eval-string "(edom-dyn-bind (lambda () edom-dyn-v))") 'package)
  (check-equal? (el-eval-string "edom-dyn-v") 'global))

; spec: lisp/elisp-lite#R96
(test-case "a binding made on a guarded package's thread is undone when it signals or throws"
  (check-equal? (el-eval-string "(condition-case nil (edom-dyn-fail) (error edom-dyn-v))") 'global)
  (check-equal? (el-eval-string "(list (catch 'edom-dyn-tag (edom-dyn-throw)) edom-dyn-v)")
                '(package global)))

; spec: lisp/elisp-lite#R103
(test-case "elisp-lite's match data is one, as Emacs's: a package's match is the caller's"
  (check-equal? (el-eval-string "(progn (string-match \"c\" \"abc\") (edom-dyn-match) (match-beginning 0))") 1))
