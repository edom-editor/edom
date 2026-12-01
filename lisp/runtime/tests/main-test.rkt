#lang racket/base
;; Subprocess tests: run `racket lisp/runtime/main.rkt --socket ...` for real, with the mock
;; core listening on a Unix socket.

(require rackunit
         racket/file
         racket/list
         racket/port
         compiler/find-exe
         "../mock-core.rkt"
         "../unix-socket.rkt"
         "support.rkt")

(define racket-exe (find-exe))
(define main-file (build-path lisp-dir "runtime" "main.rkt"))

(define (write-file! path . lines)
  (call-with-output-file path #:exists 'truncate
    (lambda (out) (for ([line lines]) (displayln line out)))))

;; Start the runtime with `args` (after --socket PATH). Calls `body` with the mock core and a
;; thunk that waits for the process and returns its exit code and stderr text.
(define (call-with-runtime dir args body
                           #:protocol [protocol 29] #:text [text ""] #:point [point 0]
                           #:main [main-file main-file])
  (define socket-path (build-path dir "core.sock"))
  (when (file-exists? socket-path) (delete-file socket-path))
  (define listener (unix-socket-listen socket-path))
  (define-values (proc out in err)
    (apply subprocess #f #f #f racket-exe (path->string main-file)
           "--socket" (path->string socket-path) args))
  (close-output-port in)
  (define err-text (open-output-string))
  (define drains
    (list (thread (lambda () (with-handlers ([exn:fail? void]) (copy-port err err-text))))
          (thread (lambda () (with-handlers ([exn:fail? void]) (copy-port out (open-output-nowhere)))))))
  (define (finish [timeout 60])
    (define exited? (sync/timeout timeout proc))
    (unless exited? (subprocess-kill proc #t))
    (for-each thread-wait drains)
    (values (and exited? (subprocess-status proc)) (get-output-string err-text)))
  (dynamic-wind
   void
   (lambda ()
     (define-values (core-in core-out) (unix-socket-accept listener 60))
     (unless core-in (error 'call-with-runtime "the runtime did not connect"))
     (define m
       (start-mock-core core-in core-out #:protocol protocol #:text text #:point point))
     (body m finish))
   (lambda ()
     (subprocess-kill proc #t)
     (unix-socket-close-listener listener)
     (close-input-port out)
     (close-input-port err))))

(define (call-with-temp-dir body)
  (define dir (make-temporary-file "edom~a" 'directory))
  (dynamic-wind void (lambda () (body dir)) (lambda () (delete-directory/files dir))))

; spec: lisp/runtime#R8
(test-case "the runtime loads init files, serves invokes and exits 0 when the socket closes"
  (call-with-temp-dir
   (lambda (dir)
     (define good (build-path dir "good.rkt"))
     (define broken (build-path dir "broken.rkt"))
     (define missing (build-path dir "missing.rkt"))
     (define later (build-path dir "later.rkt"))
     (write-file! good
                  "#lang control"
                  ";; a temporary init file"
                  ""
                  "(define-command shout"
                  "  #:effect reversible"
                  "  \"Append an exclamation mark.\""
                  "  (goto-char (point-max))"
                  "  (insert \"!\"))"
                  ""
                  "(define-command fail-on-purpose"
                  "  (error \"deliberate failure\"))"
                  ""
                  "(keymap-set global-map \"C-c !\" shout)")
     (write-file! broken
                  "#lang racket/base"
                  "(error \"this init file is broken\")")
     (write-file! later
                  "#lang control"
                  "(define-command later-command #:effect pure \"Loaded after a broken file.\" (point))")
     (call-with-runtime
      dir
      (list "--init" (path->string good)
            "--init" (path->string broken)
            "--init" (path->string missing)
            "--init" (path->string later))
      #:text "hello" #:point 0
      (lambda (m finish)
        (check-true (mock-wait-ready m 120) "ready")
        (check-match (mock-hello m) `(hello (protocol 29) (runtime ,(regexp #rx"^racket-cs "))))
        ;; Sources outside the repository are absolute paths; lines are 1-based.
        (define (resolved p) (path->string (resolve-path p)))
        (define commands (reverse (mock-commands m)))
        (check-equal? (map first commands) '("shout" "fail-on-purpose" "later-command"))
        (check-equal? (map second commands) '(reversible reversible pure))
        (check-equal? (third (first commands)) "Append an exclamation mark.")
        (check-equal? (map fifth commands) '(4 10 2))
        (check-true (absolute-path? (fourth (first commands))))
        (check-regexp-match #rx"good[.]rkt$" (fourth (first commands)))
        (check-regexp-match #rx"later[.]rkt$" (fourth (third commands)))
        (check-equal? (mock-bindings m) '(("global" "C-c !" "shout")))
        ;; Registrations come before ready.
        (define tags (map car (reverse (mock-messages m))))
        (check-equal? (first tags) 'hello)
        (check-equal? (filter (lambda (t) (memq t '(define-command bind-key ready))) tags)
                      '(define-command define-command bind-key define-command ready))
        ;; Invokes work.
        (check-equal? (mock-run! m "shout") '(ok))
        (check-equal? (mock-run! m "shout") '(ok))
        (check-equal? (mock-text m) "hello!!")
        (check-equal? (mock-point m) 7)
        (check-equal? (mock-run! m "fail-on-purpose") '(error "control-error" "deliberate failure"))
        (check-match (mock-run! m "nope") (list 'error "unknown-command" _))
        ;; Loading modules collects garbage, so pauses have been reported.
        (check-true (pair? (mock-gc-pauses m)))
        (mock-close! m)
        (define-values (status stderr) (finish))
        (check-equal? status 0)
        (check-regexp-match #rx"broken[.]rkt failed to load: this init file is broken" stderr)
        (check-regexp-match #rx"missing[.]rkt failed to load" stderr))))))

(test-case "upcase-word-at-point through the real runtime and lisp/examples/commands.rkt"
  (call-with-temp-dir
   (lambda (dir)
     (call-with-runtime
      dir
      (list "--init" (path->string (build-path lisp-dir "examples" "commands.rkt")))
      #:text "grüße aus edom" #:point 2
      (lambda (m finish)
        (check-true (mock-wait-ready m 120))
        (check-match (mock-commands m)
                     (list (list "upcase-word-at-point" 'reversible _ (regexp #rx"lisp/examples/commands[.]rkt$") 4)))
        (check-equal? (mock-bindings m) '(("global" "C-c u" "upcase-word-at-point")))
        (check-equal? (mock-run! m "upcase-word-at-point") '(ok))
        (check-equal? (mock-text m) "GRÜSSE aus edom")
        (check-equal? (mock-point m) 6)
        (check-equal? (length (mock-requests m)) 2)
        (check-equal? (length (mock-batches m)) 1)
        (mock-close! m)
        (define-values (status stderr) (finish))
        (check-equal? status 0))))))

; spec: lisp/runtime#R9
(test-case "started through a symbolic link, the runtime still shares one registry with init files"
  (call-with-temp-dir
   (lambda (dir)
     (define link (build-path dir "lisp-link"))
     (make-file-or-directory-link (simplify-path (path->complete-path lisp-dir)) link)
     (call-with-runtime
      dir
      (list "--init" (path->string (build-path link "examples" "commands.rkt")))
      #:main (build-path link "runtime" "main.rkt")
      #:text "one two" #:point 0
      (lambda (m finish)
        (check-true (mock-wait-ready m 120))
        (check-equal? (map car (mock-commands m)) '("upcase-word-at-point"))
        (check-equal? (mock-run! m "upcase-word-at-point") '(ok))
        (check-equal? (mock-text m) "ONE two")
        (mock-close! m)
        (define-values (status stderr) (finish))
        (check-equal? status 0))))))

; spec: lisp/runtime#R9
(test-case "with no --init the default init module is loaded"
  (call-with-temp-dir
   (lambda (dir)
     (call-with-runtime
      dir
      '()
      (lambda (m finish)
        (check-true (mock-wait-ready m 120))
        ;; `C-c` with a letter is the user's: edom's own init binds none (decision 0129).
        (check-equal? (filter (lambda (b) (regexp-match? #rx"^C-c [A-Za-z]$" (cadr b)))
                              (mock-bindings m))
                      '())
        (mock-close! m)
        (define-values (status stderr) (finish))
        (check-equal? status 0)
        (check-false (regexp-match? #rx"failed to load" stderr) stderr))))))

; spec: security/principals#R70
(test-case "the owner's runtime loads no --package file: guarded code runs only in the sandbox"
  (call-with-temp-dir
   (lambda (dir)
     (define pkg (build-path dir "pkg.rkt"))
     (write-file! pkg
                  "#lang control"
                  "(define-command pkg-command #:effect pure \"A guarded package's.\" (point))")
     (call-with-runtime
      dir
      (list "--package" (path->string pkg))
      (lambda (m finish)
        (check-true (mock-wait-ready m 120))
        (check-false (member "pkg-command" (map car (mock-commands m))))
        (mock-close! m)
        (define-values (status stderr) (finish))
        (check-equal? status 0)
        (check-regexp-match #rx"pkg[.]rkt is not loaded: guarded packages run only in the sandbox" stderr))))))

; spec: lisp/runtime#R10
(test-case "a refused handshake exits 1"
  (call-with-temp-dir
   (lambda (dir)
     (call-with-runtime
      dir
      '()
      #:protocol 2
      (lambda (m finish)
        (define-values (status stderr) (finish))
        (check-equal? status 1)
        (check-regexp-match #rx"the core speaks protocol 2, this runtime speaks 29" stderr)
        (check-false (mock-ready? m)))))))

; spec: lisp/runtime#R49
(test-case "a broken frame from the core exits 1"
  (call-with-temp-dir
   (lambda (dir)
     (call-with-runtime
      dir
      '()
      (lambda (m finish)
        (check-true (mock-wait-ready m 120))
        (mock-send-bytes! m (bytes 255 255 255 255))
        (define-values (status stderr) (finish))
        (check-equal? status 1)
        (check-regexp-match #rx"connection lost" stderr))))))

(test-case "bad arguments exit 2; an unreachable socket exits 1"
  (define (run . args)
    (define-values (proc out in err) (apply subprocess #f #f #f racket-exe (path->string main-file) args))
    (close-output-port in)
    (define text (port->string err))
    (subprocess-wait proc)
    (close-input-port out)
    (close-input-port err)
    (values (subprocess-status proc) text))
  (let-values ([(status text) (run)])
    (check-equal? status 2)
    (check-regexp-match #rx"missing --socket" text))
  (let-values ([(status text) (run "--frobnicate" "x")])
    (check-equal? status 2))
  (let-values ([(status text) (run "--socket")])
    (check-equal? status 2))
  (let-values ([(status text) (run "--socket" "/nonexistent/edom.sock")])
    (check-equal? status 1)
    (check-regexp-match #rx"edom runtime:" text)))
