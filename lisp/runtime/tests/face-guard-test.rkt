#lang racket/base
;; SEC-0106: a guarded package's faces are its own: it may not define again a face the
;; owner or another package defined, nor one whose `#rrggbb` colours would hide its text,
;; and it defines a bounded number of them.

(require racket/file
         rackunit
         runtime/api
         runtime/package)

;; These packages are written in racket/base: the guard is tested as the sandboxed runtime's
;; second layer, where every language is allowed (spec/lisp/runtime.md#R103).
(set-racket-language-packages! #t)


(define dir (make-temporary-file "edom-sec106-~a" 'directory))

;; A guarded package of nothing, loaded from FILE: its name.
(define (guarded file)
  (define f (build-path dir file))
  (with-output-to-file f (lambda () (void (write-string "#lang racket/base\n"))) #:exists 'truncate)
  (load-package! f))

(define a (guarded "a.rkt"))
(define b (guarded "b.rkt"))

(define (face name #:fg [fg '()] #:bg [bg '()] #:doc [doc "A face."])
  (face-definition name doc #f fg bg 'unset 'unset))

;; The error message of defining `d` as package `p` (#f: the owner), or #f.
(define (define-as p d)
  (with-handlers ([exn:fail? exn-message])
    (if p (call-as-package p (lambda () (register-face! d))) (register-face! d))
    #f))

; spec: engine/faces-themes#R21
(test-case "a guarded package defines its own faces and not others'"
  (check-false (define-as #f (face "owner-face" #:fg '("#336699"))))
  (check-false (define-as a (face "a-face" #:fg '("error"))))
  (check-false (define-as a (face "a-face" #:fg '("#202020" "#e0e0e0"))) "its own again")
  (check-regexp-match #rx"the owner defined it" (define-as a (face "owner-face")))
  (check-regexp-match #rx"defined it" (define-as b (face "a-face")))
  ;; The owner may define anything again.
  (check-false (define-as #f (face "a-face" #:fg '("#000000")))))

; spec: engine/faces-themes#R21
(test-case "a guarded package's colours must stand out from the background"
  (check-regexp-match #rx"too close to the background of light themes"
                      (define-as a (face "a-white" #:fg '("#fefefe"))))
  (check-regexp-match #rx"too close to the background of dark themes"
                      (define-as a (face "a-black" #:fg '("#202020" "#050505"))))
  (check-regexp-match #rx"too alike"
                      (define-as a (face "a-same" #:fg '("#777777") #:bg '("#787878"))))
  (check-regexp-match #rx"background is too close to the text"
                      (define-as a (face "a-dark-bg" #:bg '("#101010" "#202020"))))
  (check-false (define-as a (face "a-mid" #:fg '("#777777"))))
  ;; The owner's are the owner's business.
  (check-false (define-as #f (face "owner-white" #:fg '("#ffffff")))))

; spec: engine/faces-themes#R21
(test-case "a guarded package's faces are bounded"
  (check-regexp-match #rx"longer than 128"
                      (define-as a (face (make-string 200 #\x))))
  (check-regexp-match #rx"documentation is longer"
                      (define-as a (face "a-long-doc" #:doc (make-string 5000 #\d))))
  ;; 512 faces, then no new one; one of its own again still is.
  (for ([i (in-range 512)])
    (check-false (define-as b (face (format "b-face-~a" i)))))
  (check-false (define-as b (face "b-face-1" #:fg '("#336699"))) "its own again")
  (check-regexp-match #rx"512 faces already" (define-as b (face "b-face-new"))))

;; The runtime's own contrast, which it does not export.
(require/expose runtime/api (contrast))

; spec: engine/faces-themes#R67
(test-case "the runtime's contrast is the core's"
  ;; The pairs and ratios of `CONTRASTS` in core/src/theme/spec.rs.
  (for ([pair (in-list '((#x000000 #xffffff 21.0)
                         (#x0a0a0a #x0b0b0b 1.0058690363860938)
                         (#x777777 #xffffff 4.478089453577214)
                         (#x0b0b0b #x0a0a0a 1.0058690363860938)
                         (#x123456 #xfedcba 9.78655899725774)
                         (#x0a0000 #x000a00 1.0301217816560388)))])
    (check-= (contrast (car pair) (cadr pair)) (caddr pair) 1e-9 (format "~s" pair))))

(delete-directory/files dir)
