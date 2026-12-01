#lang racket/base
;; Outside the sandbox a guarded package is written in the control Lisp or elisp-lite, never
;; in a Racket language, which could start a place the guard does not hold
;; (spec/lisp/runtime.md#R103, D9). The runtime here is not started with `--sandboxed`, so the
;; check is on, as in the owner's runtime.

(require racket/file
         rackunit
         runtime/package)

(define (write-file dir name text)
  (define file (build-path dir name))
  (make-parent-directory* file)
  (call-with-output-file file (lambda (o) (void (write-string text o))) #:exists 'truncate)
  file)

(define (load-message file)
  (with-handlers ([exn:fail? exn-message])
    (load-package! file)
    #f))

; spec: lisp/runtime#R103
(test-case "a guarded package in a Racket language is refused, before any of it runs"
  (define dir (make-temporary-file "edom-lang-~a" 'directory))
  (define marker (build-path dir "ran.txt"))
  (define file
    (write-file dir "pkg.rkt"
                (format "#lang racket/base\n(with-output-to-file ~s (lambda () (display 1)))\n"
                        (path->string marker))))
  (define message (load-message file))
  (check-regexp-match #rx"#lang racket/base" message)
  (check-regexp-match #rx"#lang control or #lang elisp-lite" message)
  (check-false (file-exists? marker))
  ;; Nor a module form, nor a reader of its own choosing.
  (check-regexp-match #rx"no #lang" (load-message (write-file dir "m.rkt" "(module m racket/base)\n")))
  (check-regexp-match #rx"no #lang"
                      (load-message (write-file dir "r.rkt" "#reader racket/base/lang/reader 1\n"))))

; spec: lisp/runtime#R103
(test-case "a control Lisp package loads, and may not reach Racket through a sibling file"
  (define dir (make-temporary-file "edom-lang-~a" 'directory))
  (define good (write-file dir "good.rkt" "#lang control\n(define answer 42)\n"))
  (check-false (load-message good))
  (check-true (module-declared? good))
  ;; Its `require` of a sibling written in racket/base is refused as the sibling loads.
  (write-file dir "lib/evil.rkt" "#lang racket/base\n(provide x)\n(define x 1)\n")
  (define main (write-file dir "main.rkt" "#lang control\n(require \"lib/evil.rkt\")\n"))
  (check-regexp-match #rx"evil.rkt, which is #lang racket/base" (load-message main)))

; spec: lisp/runtime#R103
(test-case "a compiled file a package left in its directory is never loaded"
  (define dir (make-temporary-file "edom-lang-~a" 'directory))
  (define marker (build-path dir "ran.txt"))
  ;; A .zo of a racket/base module beside a control source of the same name, newer than it.
  (define evil-dir (make-temporary-file "edom-lang-zo-~a" 'directory))
  (define evil
    (write-file evil-dir "pkg.rkt"
                (format "#lang racket/base\n(with-output-to-file ~s (lambda () (display 1)))\n"
                        (path->string marker))))
  (define zo
    (parameterize ([current-namespace (make-base-namespace)]
                   [read-accept-reader #t])
      (define code (compile (call-with-input-file evil (lambda (in)
                                                         (port-count-lines! in)
                                                         (read-syntax evil in)))))
      (define out (open-output-bytes))
      (write code out)
      (get-output-bytes out)))
  (define file (write-file dir "pkg.rkt" "#lang control\n(define fine 1)\n"))
  (make-directory* (build-path dir "compiled"))
  (call-with-output-file (build-path dir "compiled" "pkg_rkt.zo")
    (lambda (o) (write-bytes zo o)))
  (file-or-directory-modify-seconds (build-path dir "compiled" "pkg_rkt.zo")
                                    (+ 100 (file-or-directory-modify-seconds file)))
  (check-false (load-message file))
  (check-false (file-exists? marker)))

; spec: lisp/runtime#R103
(test-case "the language is the one named at the start, after comments"
  (check-equal? (module-language #";; a comment\n\n#lang control\n(x)") "control")
  (check-equal? (module-language #"#!elisp-lite\n") "elisp-lite")
  (check-equal? (module-language #"#lang racket/base") "racket/base")
  (check-false (module-language #"#| block |#\n#lang control\n"))
  (check-false (module-language #"(module m racket)")))

; spec: lisp/runtime#R103
(test-case "the sandboxed runtime allows every language"
  (define dir (make-temporary-file "edom-lang-~a" 'directory))
  (define file (write-file dir "pkg.rkt" "#lang racket/base\n(provide y)\n(define y 7)\n"))
  (set-racket-language-packages! #t)
  (check-false (load-message file))
  (check-equal? (dynamic-require file 'y) 7)
  (set-racket-language-packages! #f))
