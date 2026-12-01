#lang racket/base
;; `(load "private.rkt" t)`: an init file runs a sibling only if it is there, under the
;; owner's guard as a required sibling is (decision 0181).

(require file/sha1
         racket/file
         rackunit
         "../../runtime/api.rkt"
         "../../runtime/owner.rkt"
         "../../runtime/tests/support.rkt")

(define (write-file! path text)
  (call-with-output-file path #:exists 'truncate (lambda (o) (write-string text o))))
(define (sha path) (bytes->hex-string (call-with-input-file path sha256-bytes)))

(define init-text
  (string-append
   "#lang control\n"
   "(define-command init-loaded (insert \"i\"))\n"
   ;; What load answered, said with a key: t when it ran the file, nil when there was none.
   "(keymap-set global-map (if (load \"private.rkt\" t) \"C-c f\" \"C-c m\") 'init-loaded)\n"))

;; A fresh owner directory holding init.rkt (and private.rkt when `private` is a text),
;; checked as the host checks it: every file present is listed with its digest, except
;; those named in `unchecked`.
(define (owner-dir! private #:init [init init-text] #:unchecked [unchecked '()])
  (define dir (make-temporary-file "edom-load-~a" 'directory))
  (write-file! (build-path dir "init.rkt") init)
  (when private (write-file! (build-path dir "private.rkt") private))
  (define files
    (for/list ([name (in-list '("init.rkt" "private.rkt"))]
               #:when (file-exists? (build-path dir name))
               #:unless (member name unchecked))
      (cons (path->string (build-path dir name)) (sha (build-path dir name)))))
  (values dir files))

;; Load the directory's init.rkt under the owner's guard; the names of the commands it
;; registered, sorted, and then the keys it bound.
(define (load-init dir files)
  (reset-registry!)
  (define keys '())
  (dynamic-wind
   void
   (lambda ()
     (parameterize ([current-load/use-compiled (current-load/use-compiled)]
                    [current-module-name-resolver (current-module-name-resolver)]
                    [current-binding-sink (lambda (layer key . _) (set! keys (cons key keys)))])
       (install-owner-guard! dir files)
       (load-fresh! (build-path dir "init.rkt")))
     (append (sort (map command-name (registered-commands)) string<?) (reverse keys)))
   (lambda () (reset-registry!))))

; spec: lisp/control-language#R86
(test-case "load with NOERROR runs nothing when the file is missing"
  (define-values (dir files) (owner-dir! #f))
  (check-equal? (load-init dir files) '("init-loaded" "C-c m"))
  (delete-directory/files dir))

; spec: lisp/control-language#R86
(test-case "load runs a present sibling, checked as the owner's other files"
  (define-values (dir files)
    (owner-dir! "#lang control\n(define-command private-command (insert \"p\"))\n"))
  (check-equal? (load-init dir files) '("init-loaded" "private-command" "C-c f"))
  (delete-directory/files dir))

; spec: lisp/control-language#R86
(test-case "a sibling the host did not check is refused, NOERROR or not"
  (define-values (dir files)
    (owner-dir! "#lang control\n(define-command private-command (insert \"p\"))\n"
                #:unchecked '("private.rkt")))
  (check-exn #rx"was not checked before the runtime started" (lambda () (load-init dir files)))
  (delete-directory/files dir))

; spec: lisp/control-language#R86
(test-case "an error inside the loaded file is raised, not taken for a missing file"
  (define-values (dir files) (owner-dir! "#lang control\n(car 1)\n"))
  (check-exn #rx"car" (lambda () (load-init dir files)))
  (delete-directory/files dir))

; spec: lisp/control-language#R86
(test-case "without NOERROR a missing file is an error"
  (define-values (dir files) (owner-dir! #f #:init "#lang control\n(load \"private.rkt\")\n"))
  (check-exn exn:fail? (lambda () (load-init dir files)))
  (delete-directory/files dir))

; spec: lisp/control-language#R86
(test-case "load takes sibling .rkt files only"
  (for ([bad (list "../x.rkt" "/etc/x.rkt" "x.txt")])
    (define-values (dir files) (owner-dir! #f #:init (format "#lang control\n(load ~s t)\n" bad)))
    (check-exn #rx"sibling" (lambda () (load-init dir files)) bad)
    (delete-directory/files dir)))
