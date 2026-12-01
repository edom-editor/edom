#lang racket/base
;; Packages of use-package's store (runtime/package.rkt, protocol 12, decision 0065): loaded
;; only as the owner trusted them, every file checked against the digest the core sent,
;; read from source, under the name they were declared as and guarded.

(require file/sha1
         racket/file
         rackunit
         runtime/package)

;; These packages are written in racket/base: the guard is tested as the sandboxed runtime's
;; second layer, where every language is allowed (spec/lisp/runtime.md#R103).
(set-racket-language-packages! #t)


(define (digest text) (bytes->hex-string (sha256-bytes (open-input-string text))))

(define main-text
  (string-append "#lang racket/base\n(require \"lib/util.rkt\")\n(provide answer who)\n"
                 "(define answer (twice 21))\n"))
(define util-text
  (string-append "#lang racket/base\n(require runtime/package)\n(provide twice who)\n"
                 "(define (twice n) (* 2 n))\n(define (who) #f)\n"))

;; A checkout with its listing, as the core sends it.
(define (checkout)
  (define dir (make-temporary-file "edom-store-~a" 'directory))
  (make-directory (build-path dir "lib"))
  (display-to-file main-text (build-path dir "foo.rkt"))
  (display-to-file util-text (build-path dir "lib/util.rkt"))
  (values dir (list (list "foo.rkt" (digest main-text))
                    (list "lib/util.rkt" (digest util-text)))))

; spec: packages-system/packages#R68
(test-case "a package loads when every file is as trusted, under its declared name"
  (define-values (dir files) (checkout))
  (check-equal? (load-store-package! "foo" dir "foo.rkt" files '((net "example.com"))) "foo")
  (check-true (package-guarded? "foo"))
  (check-equal? (dynamic-require (build-path dir "foo.rkt") 'answer) 42)
  (check-equal? (store-package-name (build-path dir "lib/util.rkt")) "foo"))

; spec: packages-system/packages#R68, security/broker#R32
(test-case "a changed file, a file not listed, or a missing one is refused"
  (define-values (dir files) (checkout))
  (display-to-file "#lang racket/base\n(error 'evil)\n" (build-path dir "lib/util.rkt")
                   #:exists 'truncate)
  (check-exn #rx"lib/util.rkt is not as the owner trusted it"
             (lambda () (load-store-package! "bar" dir "foo.rkt" files '())))
  (define-values (dir2 files2) (checkout))
  (display-to-file "x" (build-path dir2 "extra.rkt"))
  (check-exn #rx"extra.rkt is not a file of the package the owner trusted"
             (lambda () (load-store-package! "baz" dir2 "foo.rkt" files2 '())))
  (define-values (dir3 files3) (checkout))
  (delete-file (build-path dir3 "lib/util.rkt"))
  (check-exn #rx"is not as the owner trusted it"
             (lambda () (load-store-package! "qux" dir3 "foo.rkt" files3 '()))))

; spec: packages-system/packages#R68, security/broker#R32
(test-case "a file changed after loading is refused when it is read later"
  (define-values (dir files) (checkout))
  (define later-text "#lang racket/base\n(provide later)\n(define later 1)\n")
  (display-to-file later-text (build-path dir "later.rkt"))
  (define all (cons (list "later.rkt" (digest later-text)) files))
  (load-store-package! "late" dir "foo.rkt" all '())
  ;; The package requires later.rkt lazily, after it was changed on disk.
  (display-to-file "#lang racket/base\n(provide later)\n(define later 666)\n"
                   (build-path dir "later.rkt") #:exists 'truncate)
  (check-exn #rx"later.rkt changed after the owner trusted it"
             (lambda () (dynamic-require (build-path dir "later.rkt") 'later))))

; spec: packages-system/packages#R68, security/broker#R32
(test-case "a compiled/ directory of the package is never used"
  (define-values (dir files) (checkout))
  (make-directory* (build-path dir "compiled"))
  (display-to-file "junk" (build-path dir "compiled" "foo_rkt.zo"))
  ;; Not listed: refused before anything loads.
  (check-exn #rx"is not a file of the package"
             (lambda () (load-store-package! "zo" dir "foo.rkt" files '()))))

; spec: packages-system/packages#R68
(test-case "an Elisp package's files are checked as each is read, not only before (decision 0084)"
  (define dir (make-temporary-file "edom-store-el-~a" 'directory))
  (define main "(defvar store-el-loaded 1)\n(provide 'storeel)\n")
  (define more "(defvar store-el-more 1)\n")
  (display-to-file main (build-path dir "storeel.el"))
  (display-to-file more (build-path dir "more.el"))
  (define files (list (list "more.el" (digest more)) (list "storeel.el" (digest main))))
  (check-equal? (load-store-package! "storeel" dir "storeel.el" files '()) "storeel")
  (define el-load (dynamic-require 'elisp-lite/main 'el-load))
  ;; A file of it read later, as trusted: loads.
  (el-load (build-path dir "more.el"))
  ;; Changed on disk after the owner trusted it: refused as it is read, before it runs.
  (display-to-file "(defvar store-el-evil 1)\n" (build-path dir "more.el") #:exists 'truncate)
  (check-exn #rx"more.el changed after the owner trusted it"
             (lambda () (el-load (build-path dir "more.el"))))
  ;; Elisp files elsewhere are not the store's business.
  (define other (make-temporary-file "edom-other-~a.el"))
  (display-to-file "(defvar store-el-other 1)\n" other #:exists 'truncate)
  (el-load other))

; spec: lisp/runtime#R46, packages-system/packages#R30
(test-case "#:config runs once its package has loaded, once (decision 0082)"
  (define ran 0)
  (add-package-config! "configured" (lambda () (set! ran (add1 ran))))
  (check-equal? ran 0)
  (run-package-configs! "configured")
  (check-equal? ran 1)
  (run-package-configs! "configured")
  (check-equal? ran 1))
