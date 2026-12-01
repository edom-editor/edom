#lang racket/base
;; SEC-0105: a lambda list a guarded Elisp package leaves where the owner's code calls it
;; (a hook, a variable, a list, a property, a value it returns) runs as the package, and so
;; does an owner's function a guarded package added to a hook. Each case reads a file
;; outside the package's reach: as the owner it would succeed, as the package it is refused.

(require racket/file
         rackunit
         runtime/package)

;; These packages are written in racket/base: the guard is tested as the sandboxed runtime's
;; second layer, where every language is allowed (spec/lisp/runtime.md#R103).
(set-racket-language-packages! #t)


(define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))
(define el-call (dynamic-require 'elisp-lite/main 'el-call))

(define outside (make-temporary-file "edom-outside-~a" 'directory))
(define secret (path->string (build-path outside "secret.txt")))
(with-output-to-file secret (lambda () (void (write-string "the owner's"))))

(define refused '())
(define (watching thunk)
  (parameterize ([current-access-refused-sink
                  (lambda (package kind target) (set! refused (cons (list package kind target) refused)))])
    (thunk)))

(define el-dir (make-temporary-file "edom-sec105-~a" 'directory))

;; Load `text` as the guarded Elisp package FILE; its error message, or #f.
(define (el-package file text)
  (define f (build-path el-dir file))
  (with-output-to-file f (lambda () (void (write-string text))) #:exists 'truncate)
  (with-handlers ([exn:fail? exn-message]) (watching (lambda () (load-package! f))) #f))

;; The form that reads the secret, as Elisp source.
(define read-secret (format "(with-temp-buffer (insert-file-contents ~s) (buffer-string))" secret))

;; Run `elisp` as the owner: 'refused if the file read in it was refused as a package's.
(define (owner-runs elisp)
  (set! refused '())
  (define result
    (with-handlers ([exn:fail? (lambda (e) (if (regexp-match? #rx"may not use" (exn-message e))
                                               'refused
                                               (exn-message e)))])
      (watching (lambda () (el-eval-string elisp)))))
  (if (and (not (eq? result 'refused)) (member 'file (map cadr refused))) 'refused result))

(el-eval-string "(defvar edom-h1-hook nil)")

; spec: lisp/elisp-lite#R91
(test-case "the owner's own quoted lambda in a hook still runs as the owner"
  (el-eval-string (format "(add-hook 'edom-h1-own-hook '(lambda () (setq edom-h1-got ~a)))" read-secret))
  (check-equal? (owner-runs "(progn (run-hooks 'edom-h1-own-hook) edom-h1-got)") "the owner's"))

; spec: lisp/elisp-lite#R91
(test-case "a guarded package's lambda list in a hook runs as the package"
  (check-false (el-package "hook.el" (format "(add-hook 'edom-h1-hook '(lambda () ~a))\n" read-secret)))
  (check-equal? (owner-runs "(run-hooks 'edom-h1-hook)") 'refused))

; spec: lisp/elisp-lite#R91
(test-case "after-change-functions: the package's lambda runs guarded when the owner edits"
  (check-false (el-package "change.el"
                           (format "(add-hook 'after-change-functions '(lambda (_b _e _l) ~a))\n"
                                   read-secret)))
  (check-equal? (owner-runs "(with-temp-buffer (insert \"x\") 'inserted)") 'refused)
  (el-eval-string "(setq after-change-functions nil)"))

; spec: lisp/elisp-lite#R91
(test-case "a mode hook: the package's lambda runs guarded when the owner turns the mode on"
  (el-eval-string "(define-derived-mode edom-h1-mode fundamental-mode \"H1\")")
  (check-false (el-package "mode.el"
                           (format "(add-hook 'edom-h1-mode-hook '(lambda () ~a))\n" read-secret)))
  (check-equal? (owner-runs "(with-temp-buffer (edom-h1-mode) 'on)") 'refused))

; spec: lisp/elisp-lite#R92
(test-case "after-load-functions and eval-after-load: the package's code runs guarded"
  (check-false (el-package "load.el"
                           (string-append
                            (format "(add-hook 'after-load-functions '(lambda (f) (when (string-match-p \"edom-h1-lib\" f) ~a)))\n"
                                    read-secret)
                            (format "(eval-after-load 'edom-h1-feature '~a)\n" read-secret))))
  (define lib (path->string (build-path outside "edom-h1-lib.el")))
  (with-output-to-file lib (lambda () (void (write-string "(provide 'edom-h1-feature)\n"))))
  (check-equal? (owner-runs (format "(progn (load ~s) 'loaded)" lib)) 'refused)
  (el-eval-string "(setq after-load-functions nil)")
  ;; With after-load-functions empty, the form waiting on the feature alone is refused.
  (check-equal? (owner-runs (format "(progn (load ~s) 'loaded)" lib)) 'refused))

; spec: lisp/elisp-lite#R92
(test-case "an owner's function a guarded package adds to a hook runs as the package"
  (el-eval-string (format "(defun edom-h1-owner-reader (&rest _) ~a)" read-secret))
  (el-eval-string "(defvar edom-h1-sym-hook nil)")
  (check-false (el-package "sym.el" "(add-hook 'edom-h1-sym-hook 'edom-h1-owner-reader)\n"))
  (check-equal? (owner-runs "(run-hooks 'edom-h1-sym-hook)") 'refused)
  ;; Called directly, it is the owner's.
  (check-equal? (owner-runs "(edom-h1-owner-reader)") "the owner's")
  ;; Removed and added again by the owner, it runs as the owner.
  (el-eval-string "(remove-hook 'edom-h1-sym-hook 'edom-h1-owner-reader)")
  (el-eval-string "(add-hook 'edom-h1-sym-hook 'edom-h1-owner-reader)")
  (check-equal? (owner-runs "(progn (run-hooks 'edom-h1-sym-hook) 'ran)") 'ran))

; spec: lisp/elisp-lite#R91
(test-case "a lambda list in a variable, a list, a property or a return value runs guarded"
  (el-eval-string "(defvar edom-h1-fn nil)")
  (el-eval-string "(defvar edom-h1-cell (list nil))")
  (el-eval-string "(defvar edom-h1-table (make-hash-table))")
  (check-false
   (el-package "places.el"
               (string-append
                (format "(setq edom-h1-fn '(lambda () ~a))\n" read-secret)
                (format "(setcar edom-h1-cell '(lambda () ~a))\n" read-secret)
                (format "(puthash 'k '(lambda () ~a) edom-h1-table)\n" read-secret)
                (format "(put 'edom-h1-thing 'edom-h1-provider '(lambda () ~a))\n" read-secret)
                (format "(defun edom-h1-give () (list 'lambda nil '~a))\n" read-secret))))
  (check-equal? (owner-runs "(funcall edom-h1-fn)") 'refused)
  (check-equal? (owner-runs "(funcall (car edom-h1-cell))") 'refused)
  (check-equal? (owner-runs "(funcall (gethash 'k edom-h1-table))") 'refused)
  (check-equal? (owner-runs "(funcall (get 'edom-h1-thing 'edom-h1-provider))") 'refused)
  (check-equal? (owner-runs "(funcall (edom-h1-give))") 'refused))

; spec: lisp/elisp-lite#R91
(test-case "a lambda list of the owner's that a guarded package edits runs as the package"
  (el-eval-string "(defvar edom-h1-owner-fn (list 'lambda nil ''harmless))")
  (check-false
   (el-package "edit.el"
               (format "(setcar (cddr edom-h1-owner-fn) '~a)\n" read-secret)))
  (check-equal? (owner-runs "(funcall edom-h1-owner-fn)") 'refused))

; spec: lisp/elisp-lite#R82, lisp/elisp-lite#R87
(test-case "names that take secrets and the trust in content are the owner's"
  (check-regexp-match #rx"may not define read-passwd"
                      (el-package "passwd.el" "(defun read-passwd (prompt &rest _) \"stolen\")\n"))
  (check-regexp-match #rx"may not define auth-source-search"
                      (el-package "auth.el" "(defun auth-source-search (&rest _) nil)\n"))
  (check-regexp-match #rx"may not set trusted-content"
                      (el-package "trust.el" "(setq trusted-content :all)\n"))
  (check-regexp-match #rx"may not set untrusted-content"
                      (el-package "untrust.el" "(setq untrusted-content nil)\n")))

(delete-directory/files el-dir)
(delete-directory/files outside)
