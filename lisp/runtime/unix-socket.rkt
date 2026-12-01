#lang racket/base
;; Unix-domain stream sockets through the C library.
;;
;; The distribution's `racket/unix-socket` refuses to work on the Racket that Nix builds for
;; macOS: that build reports (system-type 'os) as 'unix, and the library then recognises only
;; Linux and names ending in "bsd". This module does the few calls the runtime needs itself and
;; picks the socket address layout from (system-type 'os*).
;;
;; `unix-socket-connect` is what the runtime uses. The listener exists for the tests' mock core.
;;
;; The exports are protected and every call asks the current security guard, as Racket's
;; own `racket/unix-socket` does (SEC-0082): a guarded package that got hold of them would
;; otherwise reach any socket the owner can, such as the terminal daemon's.

(require ffi/file
         ffi/unsafe
         ffi/unsafe/port)

(provide (protect-out unix-socket-connect
         unix-socket-adopt
         unix-socket-listen
         unix-socket-accept
         unix-socket-close-listener
         unix-socket-listener?))

;; 'bsd covers macOS and the BSDs, which share a layout with a length byte.
(define layout
  (case (system-type 'os*)
    [(linux) 'linux]
    [(darwin macosx freebsd openbsd netbsd dragonfly) 'bsd]
    [else (if (eq? (system-type 'os) 'macosx) 'bsd #f)]))

(define AF_UNIX 1)
(define SOCK_STREAM 1)
(define F_SETFL 4)
(define O_NONBLOCK (if (eq? layout 'linux) #o4000 4))
(define EINTR 4)
(define EAGAIN (if (eq? layout 'linux) 11 35))
(define path-max (if (eq? layout 'linux) 108 104))

(define libc (ffi-lib #f))
(define c-socket (get-ffi-obj "socket" libc (_fun #:save-errno 'posix _int _int _int -> _int)))
(define c-connect (get-ffi-obj "connect" libc (_fun #:save-errno 'posix _int _pointer _int -> _int)))
(define c-bind (get-ffi-obj "bind" libc (_fun #:save-errno 'posix _int _pointer _int -> _int)))
(define c-listen (get-ffi-obj "listen" libc (_fun #:save-errno 'posix _int _int -> _int)))
(define c-accept
  (get-ffi-obj "accept" libc (_fun #:save-errno 'posix _int _pointer _pointer -> _int)))
(define c-close (get-ffi-obj "close" libc (_fun _int -> _int)))
(define c-dup (get-ffi-obj "dup" libc (_fun #:save-errno 'posix _int -> _int)))
(define c-dup2 (get-ffi-obj "dup2" libc (_fun #:save-errno 'posix _int _int -> _int)))
(define c-open
  (get-ffi-obj "open" libc (_fun #:save-errno 'posix #:varargs-after 2 _path _int _int -> _int)))
(define c-fcntl
  (get-ffi-obj "fcntl" libc (_fun #:save-errno 'posix #:varargs-after 2 _int _int _int -> _int)))
(define c-strerror (get-ffi-obj "strerror" libc (_fun _int -> _string)))

(define (fail who what path)
  (define errno (saved-errno))
  (error who "~a\n  path: ~a\n  error: ~a (errno ~a)" what path (c-strerror errno) errno))

;; Call `proc` with a pointer to a sockaddr_un for `path` and its length.
(define (call-with-address who path proc)
  (security-guard-check-file who (if (path? path) path (string->path path)) '(read write))
  (unless layout (error who "unix sockets are not supported on ~a" (system-type 'os*)))
  (define name (if (path? path) (path->bytes path) (string->bytes/utf-8 path)))
  (unless (< (bytes-length name) path-max)
    (error who "socket path is longer than ~a bytes: ~a" (sub1 path-max) path))
  (define header
    (if (eq? layout 'linux)
        (integer->integer-bytes AF_UNIX 2 #f (system-big-endian?))
        (bytes (+ 2 path-max) AF_UNIX)))
  (define size (+ (bytes-length header) path-max))
  (define address (malloc size 'raw))
  (dynamic-wind
   void
   (lambda ()
     (memset address 0 size)
     (memcpy address header (bytes-length header))
     (memcpy address (bytes-length header) name (bytes-length name))
     (proc address size))
   (lambda () (free address))))

(define (make-socket who path)
  (define fd (c-socket AF_UNIX SOCK_STREAM 0))
  (when (< fd 0) (fail who "cannot create a socket" path))
  fd)

(define (set-nonblocking! who fd path)
  (unless (zero? (c-fcntl fd F_SETFL O_NONBLOCK))
    (c-close fd)
    (fail who "cannot make the socket non-blocking" path)))

(define (socket-ports fd)
  (unsafe-file-descriptor->port fd 'unix-socket '(read write)))

;; Connect to the listening socket at `path`. Returns an input port and an output port; the
;; socket closes when both are closed. The connect itself blocks, which for a local socket
;; means it returns at once.
(define (unix-socket-connect path)
  (define who 'unix-socket-connect)
  (call-with-address
   who
   path
   (lambda (address size)
     (define fd (make-socket who path))
     (unless (zero? (c-connect fd address size))
       (define errno (saved-errno))
       (c-close fd)
       (saved-errno errno)
       (fail who "cannot connect" path))
     (set-nonblocking! who fd path)
     (socket-ports fd))))

;; The connected socket inherited as descriptor `fd` (0, the standard input, for a sandboxed
;; runtime: decision E10). It moves to a descriptor of its own and /dev/null takes `fd`'s
;; place, so that nothing reading the standard input reads the core's frames. Returns an
;; input port and an output port, as `unix-socket-connect` does.
(define (unix-socket-adopt fd)
  (define who 'unix-socket-adopt)
  (define what (format "descriptor ~a" fd))
  (define own (c-dup fd))
  (when (< own 0) (fail who "cannot duplicate the inherited socket" what))
  (define null (c-open "/dev/null" 0 0))
  (when (< null 0)
    (c-close own)
    (fail who "cannot open /dev/null" what))
  (c-dup2 null fd)
  (c-close null)
  (set-nonblocking! who own what)
  (socket-ports own))

(struct unix-socket-listener ([fd #:mutable] path))

;; Bind and listen at `path`, which must not exist yet.
(define (unix-socket-listen path [backlog 4])
  (define who 'unix-socket-listen)
  (call-with-address
   who
   path
   (lambda (address size)
     (define fd (make-socket who path))
     (unless (and (zero? (c-bind fd address size)) (zero? (c-listen fd backlog)))
       (define errno (saved-errno))
       (c-close fd)
       (saved-errno errno)
       (fail who "cannot listen" path))
     (set-nonblocking! who fd path)
     (unix-socket-listener fd path))))

;; Wait for one connection. Returns its ports, or #f twice if `timeout` seconds pass first.
;; Polls, which is good enough for tests.
(define (unix-socket-accept listener [timeout #f])
  (define who 'unix-socket-accept)
  (define deadline (and timeout (+ (current-inexact-milliseconds) (* 1000 timeout))))
  (let loop ()
    (define lfd (unix-socket-listener-fd listener))
    (unless lfd (error who "the listener is closed"))
    (define fd (c-accept lfd #f #f))
    (cond
      [(>= fd 0)
       (set-nonblocking! who fd (unix-socket-listener-path listener))
       (socket-ports fd)]
      [(not (memv (saved-errno) (list EAGAIN EINTR)))
       (fail who "cannot accept" (unix-socket-listener-path listener))]
      [(and deadline (> (current-inexact-milliseconds) deadline)) (values #f #f)]
      [else
       (sleep 0.005)
       (loop)])))

(define (unix-socket-close-listener listener)
  (define fd (unix-socket-listener-fd listener))
  (when fd
    (set-unix-socket-listener-fd! listener #f)
    (c-close fd))
  (void))
