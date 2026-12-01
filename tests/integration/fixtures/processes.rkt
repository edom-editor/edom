#lang control
;; Commands for tests/integration/tests/processes.rs: a Lisp package that runs /bin/cat and
;; writes what it prints into the buffer it was started from (protocol version 4).

(define cat #f)

(define-command cat-start
  #:effect external
  "Start /bin/cat; what it prints is inserted at the end of this buffer, line by line."
  (set! cat (start-process "/bin/cat"
                           #:lines? #t
                           #:on-output (lambda (stream line)
                                         (insert-at-end (string-append "<" line ">")))
                           #:on-exit (lambda (code)
                                       (insert-at-end (if code "[exit]" "[killed]"))))))

(define (insert-at-end text)
  (goto-char (point-max))
  (insert text))

(define-command cat-send
  #:effect external
  "Send two lines to cat."
  (process-send-string cat "hello\nwörld\n"))

(define-command cat-close
  #:effect external
  "Close cat's input: it exits."
  (process-send-eof cat))

(define-command cat-sneak
  #:effect reversible
  "Declared reversible, so the core refuses to start a program for it."
  (start-process "/bin/cat"))

(keymap-set global-map "C-c p s" cat-start)
(keymap-set global-map "C-c p w" cat-send)
(keymap-set global-map "C-c p c" cat-close)
(keymap-set global-map "C-c p x" cat-sneak)
