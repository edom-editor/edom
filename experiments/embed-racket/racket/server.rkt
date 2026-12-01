#lang racket/base
;; Subprocess baseline: connect to the host's Unix socket and answer frames
;; (docs/reference/protocol.md section 2: u32 big-endian length, then one s-expression as UTF-8).
;;   racket server.rkt --socket <path>
;;
;; `racket/unix-socket` cannot be used with the nixpkgs Racket on macOS: that build reports
;; (system-type 'os) = 'unix with library subpath "aarch64-darwin", which the library's platform
;; check maps to "unsupported" (`unix-socket-connect: unix domain sockets are not supported on
;; this platform`). So the few libc calls are made directly.

(require ffi/unsafe
         ffi/unsafe/port
         "upcase.rkt")

(define libc (ffi-lib #f))
(define c-socket (get-ffi-obj "socket" libc (_fun #:save-errno 'posix _int _int _int -> _int)))
(define c-connect
  (get-ffi-obj "connect" libc (_fun #:save-errno 'posix _int _bytes _int -> _int)))
;; fcntl is variadic; on arm64 Darwin variadic arguments are passed differently from fixed ones.
(define c-fcntl
  (get-ffi-obj "fcntl" libc (_fun #:varargs-after 2 #:save-errno 'posix _int _int _int -> _int)))

(define linux? (eq? (system-type 'os*) 'linux))
(define AF-UNIX 1)
(define SOCK-STREAM 1)
(define F-SETFL 4)
(define O-NONBLOCK (if linux? #o4000 4))

;; struct sockaddr_un: Darwin/BSD { u8 len; u8 family; char path[104]; }
;;                     Linux      { u16 family; char path[108]; }
(define (sockaddr-un path)
  (define p (path->bytes (path->complete-path path)))
  (define size (if linux? 110 106))
  (unless (< (bytes-length p) (- size 2))
    (error 'server "socket path too long: ~a" path))
  (define addr (make-bytes size 0))
  (cond
    [linux? (bytes-set! addr 0 AF-UNIX)]
    [else (bytes-set! addr 0 size) (bytes-set! addr 1 AF-UNIX)])
  (bytes-copy! addr 2 p)
  addr)

(define (unix-connect path)
  (define fd (c-socket AF-UNIX SOCK-STREAM 0))
  (when (negative? fd) (error 'server "socket failed, errno ~a" (saved-errno)))
  (define addr (sockaddr-un path))
  (unless (zero? (c-connect fd addr (bytes-length addr)))
    (error 'server "connect to ~a failed, errno ~a" path (saved-errno)))
  ;; Racket's port layer expects a non-blocking descriptor.
  (when (negative? (c-fcntl fd F-SETFL O-NONBLOCK))
    (error 'server "fcntl failed, errno ~a" (saved-errno)))
  (unsafe-file-descriptor->port fd #"edom-host" '(read write)))

(define path
  (let ([args (current-command-line-arguments)])
    (unless (and (= (vector-length args) 2) (equal? (vector-ref args 0) "--socket"))
      (error 'server "usage: server.rkt --socket <path>"))
    (vector-ref args 1)))

(define-values (in out) (unix-connect path))

(let loop ()
  (define header (read-bytes 4 in))
  (unless (eof-object? header)
    (define len (integer-bytes->integer header #f #t))
    (define payload (read-bytes len in))
    (define reply (string->bytes/utf-8 (frame-text->reply-text (bytes->string/utf-8 payload))))
    (write-bytes (integer->integer-bytes (bytes-length reply) 4 #f #t) out)
    (write-bytes reply out)
    (flush-output out)
    (loop)))
