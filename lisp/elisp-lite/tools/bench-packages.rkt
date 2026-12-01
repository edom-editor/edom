#lang racket/base
;; What tier 1 Elisp packages cost (docs/design/decisions/elisp-lite.md C-14; results in
;; docs/design/measurements.md):
;;
;;   nix develop -c racket lisp/elisp-lite/tools/bench-packages.rkt [--runs N]
;;
;; 1. Load: each third_party library loaded as a guarded package (elisp-package-load), in
;;    dependency order, in this process: time, and memory retained after a major GC.
;; 2. A command in process, against a string buffer: median and p99 time per call, and how
;;    many buffer operations it makes (each is one round trip against a real core).
;; 3. The same commands through the protocol: the runtime started as a subprocess with the
;;    libraries as `--package` files, a mock core on a Unix socket sending `invoke`s; time
;;    from invoke to done.

(require racket/cmdline
         racket/list
         racket/file
         racket/port
         racket/math
         compiler/find-exe
         "../main.rkt"
         "../package.rkt"
         "../suite.rkt"
         "../../runtime/api.rkt"
         "../../runtime/mock-core.rkt"
         "../../runtime/unix-socket.rkt")

(module test racket/base)   ; a tool, not a test

(define runs 2000)
(command-line #:once-each [("--runs") n "Calls per command (default 2000)" (set! runs (string->number n))])

(define libraries '("dash" "s" "f" "ht" "string-inflection" "move-text"))
(for ([l (in-list libraries)])
  (unless (file-exists? (build-path (third-party-dir l) (string-append l ".el")))
    (eprintf "bench-packages: third_party/~a is missing; run scripts/fetch-elisp.sh\n" l)
    (exit 2)))
(define (lib-file l) (build-path (third-party-dir l) (string-append l ".el")))

(define (memory)
  (collect-garbage 'major)
  (collect-garbage 'major)
  (current-memory-use))

(define (quantile xs q)
  (define v (list->vector (sort xs <)))
  (vector-ref v (min (sub1 (vector-length v)) (exact-floor (* q (vector-length v))))))

;; ---------------------------------------------------------------------------------------------
(printf "## Load as packages (in process)\n\n| library | load ms | retained KiB | commands | refused |\n|---|---|---|---|---|\n")
(define base-memory (memory))
(for/fold ([before base-memory] #:result (void)) ([l (in-list libraries)])
  (define t0 (current-inexact-milliseconds))
  (define p (elisp-package-load (lib-file l)))
  (define ms (- (current-inexact-milliseconds) t0))
  (define after (memory))
  (printf "| ~a | ~a | ~a | ~a | ~a |\n" l (real->decimal-string ms 1)
          (quotient (- after before) 1024) (length (elisp-package-commands p))
          (length (elisp-package-refused p)))
  after)
(printf "\nAll six: ~a KiB retained.\n\n" (quotient (- (memory) base-memory) 1024))

;; ---------------------------------------------------------------------------------------------
;; A string buffer that counts the operations made on it.
(define ops 0)
(define (counting text point)
  (define b (make-string-buffer text point))
  (define (count f) (lambda args (set! ops (add1 ops)) (apply f args)))
  (buffer-backend (count (buffer-backend-insert! b)) (count (buffer-backend-delete! b))
                  (count (buffer-backend-substring b)) (count (buffer-backend-point b))
                  (count (buffer-backend-set-point! b)) (count (buffer-backend-point-max b))
                  (count (buffer-backend-char-after b))))

(define cases
  ;; command, text, point (0-based)
  (list (list "string-inflection-underscore" "  (setq someVariableName 1)\n" 15)
        (list "string-inflection-all-cycle" "  (setq some_variable_name 1)\n" 15)
        (list "move-text-down" (apply string-append (for/list ([i 20]) (format "line ~a\n" i))) 30)
        (list "move-text-up" (apply string-append (for/list ([i 20]) (format "line ~a\n" i))) 30)))

(printf "## A command in process, string buffer (~a calls)\n\n| command | median µs | p99 µs | buffer operations |\n|---|---|---|---|\n" runs)
(for ([c (in-list cases)])
  (define proc (command-proc (lookup-command (car c))))
  (define times
    (for/list ([i (in-range runs)])
      (define b (counting (cadr c) (caddr c)))
      (set! ops 0)
      (define t0 (current-inexact-milliseconds))
      (parameterize ([current-buffer-backend b]) (proc))
      (* 1000 (- (current-inexact-milliseconds) t0))))
  (printf "| ~a | ~a | ~a | ~a |\n" (car c) (real->decimal-string (quantile times 0.5) 1)
          (real->decimal-string (quantile times 0.99) 1) ops))

;; ---------------------------------------------------------------------------------------------
(define racket-exe (find-exe))
(define main-file (build-path (repo-root) "lisp" "runtime" "main.rkt"))
(define dir (make-temporary-file "elisp-bench-~a" 'directory))
(define socket-path (build-path dir "core.sock"))
(define listener (unix-socket-listen socket-path))
(define-values (proc out in err)
  (apply subprocess #f #f #f racket-exe (path->string main-file) "--socket" (path->string socket-path)
         (append* (for/list ([l (in-list libraries)]) (list "--package" (path->string (lib-file l)))))))
(close-output-port in)
(void (thread (lambda () (copy-port err (current-error-port)))))
(void (thread (lambda () (copy-port out (open-output-nowhere)))))
(define-values (core-in core-out) (unix-socket-accept listener 120))
(define spawn-t0 (current-inexact-milliseconds))
(define m (start-mock-core core-in core-out #:text "" #:point 0))
(unless (mock-wait-ready m 300) (error 'bench "the runtime did not get ready"))
(printf "\n## Through the protocol (runtime subprocess, mock core, ~a invokes)\n\n" (quotient runs 4))
(printf "Ready ~a ms after connecting (init files and the six packages).\n\n"
        (exact-round (- (current-inexact-milliseconds) spawn-t0)))
(printf "| command | median µs | p99 µs | requests per invoke |\n|---|---|---|---|\n")
(define baselines
  ;; For comparison: the control Lisp's upcase-word and elisp-lite's snake-case-word from
  ;; lisp/init (not packages).
  (list (list "upcase-word" "  (setq someVariableName 1)\n" 15)
        (list "snake-case-word" "  (setq someVariableName 1)\n" 15)))
(for ([c (in-list (append baselines cases))])
  (define times
    (for/list ([i (in-range (quotient runs 4))])
      (mock-set-buffer! m (cadr c) (caddr c))
      (define before (length (mock-requests m)))
      (define t0 (current-inexact-milliseconds))
      (mock-run! m (car c))
      (cons (* 1000 (- (current-inexact-milliseconds) t0)) (- (length (mock-requests m)) before))))
  (printf "| ~a | ~a | ~a | ~a |\n" (car c)
          (exact-round (quantile (map car times) 0.5))
          (exact-round (quantile (map car times) 0.99))
          (cdr (last times))))
(mock-close! m)
(subprocess-kill proc #t)
(unix-socket-close-listener listener)
(delete-directory/files dir)
