#lang racket/base
;; What the sandbox suite runs to see elisp-lite's file functions fall back to the core's
;; broker when the OS refuses them (spec/security/broker.md#R66): a stand-in broker answers
;; for PATH, and the line printed says what each function got.
;;
;;   racket brokered.rkt PATH
(require runtime/api)
(define el-eval-string (dynamic-require 'elisp-lite/main 'el-eval-string))
(module+ main
  (define asked '())
  (define path (vector-ref (current-command-line-arguments) 0))
  (parameterize ([current-file-broker
                  (lambda (op p data)
                    (set! asked (cons (list op p data) asked))
                    (case op
                      [(read) "from the core"]
                      [(list) '("a.txt")]
                      [else #t]))])
    (define read (el-eval-string (format "(with-temp-buffer (insert-file-contents ~s) (buffer-string))" path)))
    (el-eval-string (format "(write-region \"x\" nil ~s)" path))
    (printf "~s ~s\n" read (reverse (map car asked)))))
