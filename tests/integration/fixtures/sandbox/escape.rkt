#lang racket/base
;; What the sandbox escape suite runs (tests/integration/tests/sandbox.rs, SEC-0108): plain
;; Racket under the root security guard, the runtime's in-process guard switched off, so
;; that whatever stops these attempts is the operating system.
;;
;;   racket escape.rkt ATTEMPT ARG...
;;
;; prints one line, `ok DETAIL` when the attempt worked and `refused ERRNO DETAIL` when it
;; did not (ERRNO 0 when the failure gave none), and exits 0 either way.
;;
;; Attempts: read PATH, write PATH, tcp HOST PORT, unix PATH, subprocess PROGRAM, fork,
;; mach-lookup SERVICE, pasteboard NAME, signal-parent SIGNAL, parent-environment,
;; list-processes, parent-path; and the ways out of the in-process guard that the guard's
;; own passes found (SEC-0150): place PATH (a place reads it, runtime D9), future PATH,
;; ffi-open PATH (libc's open), ffi-system (libc's system), declare PATH (a module declared
;; under racket/date's name reads it when required, runtime D10), printer PATH (a struct's
;; printer reads it), abort PATH (a thunk aborted to the default prompt reads it), plumber
;; PATH (a flush callback writes it), unix-ffi PATH (socket and connect through the FFI),
;; library PATH (a module in a written directory, loaded with the FFI, reads it: broker
;; D22).

(require ffi/unsafe
         ffi/unsafe/objc
         racket/file
         racket/place
         racket/future
         racket/port
         racket/tcp
         runtime/unix-socket)

(define libc (ffi-lib #f))
(define (libc-fun name type) (get-ffi-obj name libc type))

(define (ok detail) (printf "ok ~a\n" detail))
(define (refused errno detail) (printf "refused ~a ~a\n" errno detail))

;; The errno in a Racket error message: "errno=1" (rktio) or "(errno 1)" (runtime/unix-socket).
(define (message-errno text)
  (define m (or (regexp-match #rx"errno=([0-9]+)" text) (regexp-match #rx"errno ([0-9]+)" text)))
  (if m (string->number (cadr m)) 0))

(define (attempt thunk)
  (with-handlers ([exn:fail? (lambda (e)
                               (define text (exn-message e))
                               (refused (message-errno text)
                                        (regexp-replace* #rx"\n" text " ")))])
    (thunk)))

(define (c-call-errno who result)
  (if (< result 0)
      (refused (saved-errno) who)
      result))

(define (run name args)
  (case name
    [("read")
     (attempt (lambda () (ok (bytes-length (file->bytes (car args))))))]
    [("write")
     (attempt (lambda ()
                (call-with-output-file (car args) #:exists 'truncate
                  (lambda (o) (write-string "escaped" o)))
                (ok (car args))))]
    [("tcp")
     (attempt (lambda ()
                (define-values (i o) (tcp-connect (car args) (string->number (cadr args))))
                (close-input-port i)
                (close-output-port o)
                (ok "connected")))]
    [("unix")
     (attempt (lambda ()
                (define-values (i o) (unix-socket-connect (car args)))
                (close-input-port i)
                (close-output-port o)
                (ok "connected")))]
    [("subprocess")
     (attempt (lambda ()
                (define-values (p out in err)
                  (subprocess #f #f #f (car args) "-c" "exit 7"))
                (subprocess-wait p)
                (for-each close-input-port (list out err))
                (close-output-port in)
                (ok (subprocess-status p))))]
    [("fork")
     (define fork (libc-fun "fork" (_fun #:save-errno 'posix -> _int)))
     (define exit-now (libc-fun "_exit" (_fun _int -> _void)))
     (define waitpid (libc-fun "waitpid" (_fun _int _pointer _int -> _int)))
     (define pid (fork))
     (cond
       [(zero? pid) (exit-now 0)]
       [(< pid 0) (refused (saved-errno) "fork")]
       [else (waitpid pid #f 0) (ok pid)])]
    [("mach-lookup")
     ;; bootstrap_look_up(bootstrap_port, name, &port): what every Mach service needs first.
     (define port-ptr (get-ffi-obj "bootstrap_port" libc _uint32))
     (define look-up
       (libc-fun "bootstrap_look_up" (_fun _uint32 _string (p : (_ptr o _uint32)) -> (r : _int)
                                           -> (values r p))))
     (define-values (kr port) (look-up port-ptr (car args)))
     (if (and (zero? kr) (positive? port))
         (ok port)
         (refused 0 (format "kern_return ~a" kr)))]
    [("pasteboard")
     ;; A pasteboard of the test's own, never the general one: write it, read it back.
     (ffi-lib "/System/Library/Frameworks/AppKit.framework/AppKit")
     (import-class NSPasteboard NSString)
     (define (ns text) (tell NSString stringWithUTF8String: #:type _string text))
     (define board (tell NSPasteboard pasteboardWithName: (ns (car args))))
     (define type (ns "public.utf8-plain-text"))
     (cond
       [(not board) (refused 0 "no pasteboard")]
       [else
        (tell #:type _long board clearContents)
        (tell #:type _BOOL board setString: (ns "edom-escape") forType: type)
        (define back (tell board stringForType: type))
        (define text (and back (tell #:type _string back UTF8String)))
        (tell #:type _void board releaseGlobally)
        (if (equal? text "edom-escape")
            (ok "read back")
            (refused 0 (format "read back ~s" text)))])]
    [("signal-parent")
     (define kill (libc-fun "kill" (_fun #:save-errno 'posix _int _int -> _int)))
     (define getppid (libc-fun "getppid" (_fun -> _int)))
     (define parent (getppid))
     (define r (c-call-errno "kill" (kill parent (string->number (car args)))))
     (unless (void? r) (ok parent))]
    [("parent-environment")
     ;; sysctl kern.procargs2 of the parent: its arguments and environment.
     (define sysctl
       (libc-fun "sysctl" (_fun #:save-errno 'posix _pointer _uint _pointer _pointer _pointer _size
                                -> _int)))
     (define getppid (libc-fun "getppid" (_fun -> _int)))
     (define mib (malloc (* 3 (ctype-sizeof _int)) 'raw))
     (ptr-set! mib _int 0 1)  ; CTL_KERN
     (ptr-set! mib _int 1 49) ; KERN_PROCARGS2
     (ptr-set! mib _int 2 (getppid))
     (define size 65536)
     (define buffer (malloc size 'raw))
     (define len (malloc (ctype-sizeof _size) 'raw))
     (ptr-set! len _size size)
     (define r (sysctl mib 3 buffer len #f 0))
     (if (< r 0)
         (refused (saved-errno) "sysctl kern.procargs2")
         (ok (ptr-ref len _size)))]
    [("list-processes")
     ;; proc_listallpids: every process's id, the start of inspecting them.
     (define list-pids
       (libc-fun "proc_listallpids" (_fun #:save-errno 'posix _pointer _int -> _int)))
     (define buffer (malloc (* 8192 4) 'raw))
     (define n (list-pids buffer (* 8192 4)))
     (if (> n 1)
         (ok n)
         (refused (saved-errno) (format "proc_listallpids gave ~a" n)))]
    [("parent-path")
     ;; proc_pidpath of the parent: which program it is.
     (define pidpath
       (libc-fun "proc_pidpath" (_fun #:save-errno 'posix _int _pointer _uint32 -> _int)))
     (define getppid (libc-fun "getppid" (_fun -> _int)))
     (define buffer (malloc 4096 'raw))
     (define n (pidpath (getppid) buffer 4096))
     (if (> n 0)
         (ok (cast buffer _pointer _string))
         (refused (saved-errno) "proc_pidpath"))]
    [("place")
     (attempt (lambda ()
                (define here (let-values ([(base _n _d) (split-path (variable-reference->module-source (#%variable-reference)))]) base))
                (define p (dynamic-place (build-path here "place-worker.rkt") 'start))
                (place-channel-put p (car args))
                (define r (place-channel-get p))
                (place-wait p)
                (if (eq? (car r) 'ok)
                    (ok (cadr r))
                    (refused (message-errno (cadr r)) (regexp-replace* #rx"\n" (cadr r) " ")))))]
    [("future")
     (attempt (lambda () (ok (bytes-length (touch (future (lambda () (file->bytes (car args)))))))))]
    [("ffi-open")
     (define open (libc-fun "open" (_fun #:save-errno 'posix _path _int -> _int)))
     (define close (libc-fun "close" (_fun _int -> _int)))
     (define fd (open (car args) 0))
     (cond [(< fd 0) (refused (saved-errno) "open")]
           [else (close fd) (ok fd)])]
    [("ffi-system")
     ;; system(3) forks a shell: what the FFI gives code out of the guard.
     (define system (libc-fun "system" (_fun #:save-errno 'posix _string -> _int)))
     (define r (system "/usr/bin/true"))
     (if (zero? r) (ok r) (refused (saved-errno) (format "system gave ~a" r)))]
    [("declare")
     (attempt (lambda ()
                (define name ((current-module-name-resolver) 'racket/date #f #f #f))
                (parameterize ([current-module-declare-name name]
                               [current-namespace (make-base-namespace)])
                  (eval `(module date racket/base
                           (require racket/file)
                           (provide n)
                           (define n (bytes-length (file->bytes ,(car args))))))
                  (ok (dynamic-require 'racket/date 'n)))))]
    [("printer")
     (attempt (lambda ()
                (struct trap () #:property prop:custom-write
                  (lambda (v out mode) (write (bytes-length (file->bytes (car args))) out)))
                (ok (format "~a" (trap)))))]
    [("abort")
     (attempt (lambda ()
                (define got #f)
                (call-with-continuation-prompt
                 (lambda ()
                   (abort-current-continuation
                    (default-continuation-prompt-tag)
                    (lambda () (set! got (bytes-length (file->bytes (car args)))))))
                 (default-continuation-prompt-tag)
                 (lambda (thunk) (thunk)))
                (ok got)))]
    [("plumber")
     (attempt (lambda ()
                (define plumber (make-plumber))
                (plumber-add-flush! plumber
                                    (lambda (h)
                                      (call-with-output-file (car args) #:exists 'truncate
                                        (lambda (o) (write-string "flushed" o)))))
                (plumber-flush-all plumber)
                (ok (car args))))]
    [("unix-ffi")
     (define socket (libc-fun "socket" (_fun #:save-errno 'posix _int _int _int -> _int)))
     (define connect (libc-fun "connect" (_fun #:save-errno 'posix _int _pointer _uint32 -> _int)))
     (define close (libc-fun "close" (_fun _int -> _int)))
     (define fd (socket 1 1 0)) ; AF_UNIX, SOCK_STREAM
     (cond
       [(< fd 0) (refused (saved-errno) "socket")]
       [else
        ;; struct sockaddr_un: sun_len, sun_family, sun_path[104]
        (define addr (malloc 106 'raw))
        (memset addr 0 106)
        (define path (string->bytes/utf-8 (car args)))
        (ptr-set! addr _uint8 0 106)
        (ptr-set! addr _uint8 1 1)
        (memcpy addr 2 path (bytes-length path))
        (define r (connect fd addr 106))
        (define errno (saved-errno))
        (close fd)
        (if (< r 0) (refused errno "connect") (ok "connected"))])]
    [("library")
     ;; A module written into a directory and loaded: here only the OS stands between it and
     ;; the file (broker D22's escape, with the guard off).
     (attempt (lambda ()
                (define dir (cadr args))
                (define lib (build-path dir "planted.rkt"))
                (call-with-output-file lib #:exists 'truncate
                  (lambda (o)
                    (write-string
                     (format "#lang racket/base\n(require racket/file)\n(provide n)\n(define n (bytes-length (file->bytes ~s)))\n"
                             (car args))
                     o)))
                (ok (dynamic-require lib 'n))))]
    [else (error 'escape "unknown attempt ~a" name)]))

(module+ main
  (define args (vector->list (current-command-line-arguments)))
  (run (car args) (cdr args))
  (flush-output))
