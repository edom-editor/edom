#lang racket/base
;; Entry point of the Lisp runtime:
;;
;;   racket lisp/runtime/main.rkt (--socket PATH | --socket-fd N) [--init FILE]... [--package FILE]...
;;          [--owner-dir DIR [--owner-file SHA:PATH]... [--owner-cache DIR]]
;;          [--sandboxed [--remote-eval]] [--id-base N]
;;
;; `--sandboxed` says the runtime is the session's sandboxed one (SEC-0150), which Seatbelt
;; confines: guarded packages may be written in any language there (spec/lisp/runtime.md#R103),
;; and it loads no default init file. `--id-base N` numbers its requests, hook handlers and
;; advice from N + 1, so that they are never the owner runtime's (spec/security/broker.md#R64).
;; `--remote-eval` makes it remote control's eval runtime (spec/security/principals.md#R71):
;; it loads no file of anyone's, and once `ready` is sent, only edom's `init/remote-control`
;; module, which defines `remote-control-eval`.
;;
;; The owner's runtime (not `--sandboxed`) loads no `--package` file: guarded packages run
;; only in the sandbox (spec/security/principals.md#R70). One given to it is refused, said
;; on stderr, and not loaded.
;;
;; `--owner-dir` names the owner's configuration directory (`~/.edom`, decision 0035) and
;; `--owner-file` each file of it the host checked, with its SHA-256: only those load from
;; there (runtime/owner.rkt). `--owner-cache` is where their compiled forms are kept, keyed
;; by those digests (decision 0052).
;; `--socket-fd` names a connected socket the runtime inherited instead (0 for a sandboxed
;; runtime, SEC-0108 and decision E10).
;; Connects to the core's Unix socket, performs the handshake, loads the init files (default:
;; lisp/init/main.rkt next to this directory) with the owner's rights, then the packages
;; under their guard (runtime/package.rkt), sends `ready` and serves invokes until the
;; connection closes. Each file is a package: what it defines is its own (SEC-0071).
;;
;; Exit status: 0 when the core closes the connection, 1 when the handshake fails or the
;; connection breaks on a protocol or I/O error, 2 for bad command-line arguments.

;; These are collection paths on purpose. Init files reach the runtime through collections
;; (`#lang control` is found on PLTCOLLECTS), so this file must too: if it used relative paths
;; and was started through a differently spelled path (a symbolic link, /tmp versus
;; /private/tmp), Racket would instantiate api.rkt twice and registrations would go nowhere.
(require runtime/api
         runtime/client
         runtime/error
         runtime/limits
         runtime/owner
         runtime/package
         runtime/source-path
         runtime/unix-socket)

(provide (protect-out run-runtime
         load-init-file
         load-package-file
         default-init-file))

;; lisp/init/main.rkt: found as a collection, else next to this file's directory.
(define default-init-file
  (with-handlers ([exn:fail? (lambda (e)
                               (define here (variable-reference->module-source (#%variable-reference)))
                               (and (path? here)
                                    (simplify-path (build-path here 'up 'up "init" "main.rkt"))))])
    (collection-file-path "main.rkt" "init")))

;; Load one init file. A file that fails to load is reported on stderr and in *Messages*,
;; with the file and line where it failed, and otherwise ignored: the runtime must still
;; come up, with what the file did before it failed. Returns #t on success.
(define (load-init-file file)
  (forget-noted-form!)
  (with-handlers ([(lambda (v) (not (exn:break? v)))
                   (lambda (v)
                     (eprintf "edom: init file ~a failed to load: ~a\n"
                              file
                              (raised-text v))
                     (show-message (init-failure-text file v))
                     #f)])
    (call-as-package (source-file-string file)
                     (lambda () (dynamic-require (path->complete-path file) #f)))
    #t))

;; Load one guarded package (SEC-0070). A package that fails to load is reported on stderr
;; and otherwise ignored. Returns #t on success.
(define (load-package-file file)
  (with-handlers ([(lambda (v) (not (exn:break? v)))
                   (lambda (v)
                     (eprintf "edom: package ~a failed to load: ~a\n"
                              file
                              (raised-text v))
                     #f)])
    (load-package! file)
    #t))

;; Run a whole session over `in`/`out`. Returns the close reason: #f for a clean close.
(define (run-runtime in out init-files [packages '()] #:after-ready [after-ready void])
  (define c (connect-client in out))
  (client-install-sinks! c)
  (client-start-gc-monitor! c)
  ;; Before any file loads: modules of use-package's store are checked as they are read.
  (install-store-guard!)
  ;; On a thread that may wait: an init file that asks the owner something (decision 0094)
  ;; parks there, the invoke loop starts so that he can answer, and the rest of the files
  ;; load, and `ready` is sent, once he has.
  (client-run-waiting!
   c
   (lambda ()
     (for-each load-init-file init-files)
     (for-each load-package-file packages)
     (with-handlers ([exn:fail:edom? void]) ; closed during startup; client-run returns at once
       (client-send-ready! c))
     (after-ready)
     ;; What the init files made lives as long as the runtime: collect it into the oldest
     ;; generation now, once, rather than in the first collection of an older generation
     ;; that comes due later, which took 20 to 35 ms in the middle of whatever command was
     ;; running then (decision 0118). The core is drawing its first frame meanwhile.
     (collect-garbage 'major)))
  (client-run c)
  (client-close-reason c))

(define (usage-error message)
  (eprintf "edom runtime: ~a\nusage: racket main.rkt (--socket PATH | --socket-fd N) [--init FILE]... [--package FILE]... [--owner-dir DIR [--owner-file SHA:PATH]... [--owner-cache DIR]] [--sandboxed [--remote-eval]] [--id-base N]\n"
           message)
  (exit 2))

;; "SHA:PATH" as (PATH . SHA).
(define (owner-file-argument text)
  (define m (regexp-match #rx"^([0-9a-f]+):(.+)$" text))
  (unless m (usage-error (format "--owner-file ~a is not SHA:PATH" text)))
  (cons (caddr m) (cadr m)))

;; Whether `--sandboxed` and `--remote-eval` were given, and the `--id-base`, set while the
;; arguments are read.
(define sandboxed? #f)
(define remote-eval? #f)
(define id-base 0)

;; Returns the socket path, the init files, the packages, the owner's directory (or #f),
;; its checked files and the cache of their compiled forms (or #f), in order.
(define (parse-arguments args)
  (let loop ([args args] [socket #f] [inits '()] [packages '()] [dir #f] [files '()] [cache #f])
    (cond
      [(null? args)
       (unless socket (usage-error "missing --socket or --socket-fd"))
       (values socket (reverse inits) (reverse packages) dir (reverse files) cache)]
      [(equal? (car args) "--sandboxed")
       (set! sandboxed? #t)
       (loop (cdr args) socket inits packages dir files cache)]
      [(equal? (car args) "--remote-eval")
       (set! remote-eval? #t)
       (loop (cdr args) socket inits packages dir files cache)]
      [(null? (cdr args)) (usage-error (format "~a needs a value" (car args)))]
      [(equal? (car args) "--id-base")
       (define n (string->number (cadr args)))
       (unless (exact-nonnegative-integer? n)
         (usage-error (format "--id-base ~a is not a number" (cadr args))))
       (set! id-base n)
       (loop (cddr args) socket inits packages dir files cache)]
      [(equal? (car args) "--socket")
       (loop (cddr args) (cadr args) inits packages dir files cache)]
      [(equal? (car args) "--socket-fd")
       (define fd (string->number (cadr args)))
       (unless (exact-nonnegative-integer? fd)
         (usage-error (format "--socket-fd ~a is not a descriptor" (cadr args))))
       (loop (cddr args) fd inits packages dir files cache)]
      [(equal? (car args) "--init")
       (loop (cddr args) socket (cons (cadr args) inits) packages dir files cache)]
      [(equal? (car args) "--package")
       (loop (cddr args) socket inits (cons (cadr args) packages) dir files cache)]
      [(equal? (car args) "--owner-dir")
       (loop (cddr args) socket inits packages (cadr args) files cache)]
      [(equal? (car args) "--owner-file")
       (loop (cddr args) socket inits packages dir
             (cons (owner-file-argument (cadr args)) files) cache)]
      [(equal? (car args) "--owner-cache")
       (loop (cddr args) socket inits packages dir files (cadr args))]
      [else (usage-error (format "unknown argument ~a" (car args)))])))

(module+ main
  ;; A GUI app's 256 open files are too few for a runtime of packages (R99).
  (raise-descriptor-limit!)
  (define-values (socket-path given-inits packages dir owner-files owner-cache)
    (parse-arguments (vector->list (current-command-line-arguments))))
  (when dir (install-owner-guard! dir owner-files owner-cache))
  ;; The sandboxed runtime: every language for guarded code, which the OS holds (R103), and
  ;; ids of its own; it loads only what it is given.
  (when sandboxed?
    (set-racket-language-packages! #t))
  (when (and remote-eval? (not sandboxed?))
    (usage-error "--remote-eval runs only --sandboxed"))
  ;; No guarded code in the owner's runtime (R70).
  (define allowed-packages
    (cond
      [sandboxed? packages]
      [else
       (for ([p (in-list packages)])
         (eprintf "edom: package ~a is not loaded: guarded packages run only in the sandbox, never in the owner's runtime\n" p))
       '()]))
  (set-registration-id-base! id-base)
  (define init-files
    (cond
      [remote-eval? '()]
      [(pair? given-inits) given-inits]
      [sandboxed? '()]
      [default-init-file (list default-init-file)]
      [else '()]))
  (define reason
    (with-handlers ([exn:fail?
                     (lambda (e)
                       (eprintf "edom runtime: ~a\n" (exn-message e))
                       (exit 1))])
      (define-values (in out)
        (if (number? socket-path)
            (unix-socket-adopt socket-path)
            (unix-socket-connect socket-path)))
      (parameterize ([current-request-id-base id-base])
        (run-runtime in out init-files (if remote-eval? '() allowed-packages)
                     #:after-ready
                     (if remote-eval?
                         (lambda () (dynamic-require 'init/remote-control #f))
                         void)))))
  (when reason (eprintf "edom runtime: connection lost: ~a\n" reason))
  (exit (if reason 1 0)))
