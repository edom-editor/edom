#lang racket/base
;; Tests for unix-socket.rkt: a listener and a client in one process.

(require rackunit
         racket/file
         "../unix-socket.rkt"
         "../wire.rkt")

(define (call-with-socket-path body)
  (define dir (make-temporary-file "edom~a" 'directory))
  (dynamic-wind void
                (lambda () (body (build-path dir "s.sock")))
                (lambda () (delete-directory/files dir))))

(test-case "connect, exchange frames both ways, see the close"
  (call-with-socket-path
   (lambda (path)
     (define listener (unix-socket-listen path))
     (define-values (none-in none-out) (unix-socket-accept listener 0.05))
     (check-false none-in)
     (define-values (client-in client-out) (unix-socket-connect path))
     (define-values (server-in server-out) (unix-socket-accept listener 5))
     (check-pred input-port? server-in)
     (write-frame '(hello (protocol 3) (runtime "λ 😀")) client-out)
     (check-equal? (read-frame server-in) '(hello (protocol 3) (runtime "λ 😀")))
     (write-frame '(welcome (protocol 3)) server-out)
     (check-equal? (read-frame client-in) '(welcome (protocol 3)))
     ;; A reader blocked on the socket does not block other Racket threads.
     (define got (make-channel))
     (thread (lambda () (channel-put got (read-frame client-in))))
     (check-false (sync/timeout 0.05 got))
     (define big (make-string 500000 #\x))
     (write-frame big server-out)
     (check-equal? (string-length (sync/timeout 5 got)) 500000)
     (close-output-port server-out)
     (close-input-port server-in)
     (check-true (eof-object? (read-frame client-in)))
     (close-input-port client-in)
     (close-output-port client-out)
     (unix-socket-close-listener listener)
     (unix-socket-close-listener listener))))

(test-case "errors name the path"
  (check-exn #rx"cannot connect.*no-such-dir/x.sock"
             (lambda () (unix-socket-connect "/tmp/no-such-dir/x.sock")))
  (check-exn #rx"longer than" (lambda () (unix-socket-connect (make-string 200 #\a))))
  (call-with-socket-path
   (lambda (path)
     (define listener (unix-socket-listen path))
     (check-exn #rx"cannot listen" (lambda () (unix-socket-listen path)))
     (unix-socket-close-listener listener)
     (check-exn #rx"closed" (lambda () (unix-socket-accept listener 1)))
     ;; Nobody listens any more.
     (check-exn #rx"cannot connect" (lambda () (unix-socket-connect path))))))
