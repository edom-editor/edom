#lang control
;; Hooks and services from the owner's control Lisp (package model step 8): a hook defined
;; and run here, which every language hears; a native package's hook (tally's) heard; a
;; service answered later (annotate) and services answered ahead of time (pushed).

(define-hook owner-ping-functions
  "Run when the owner pings, with the word pinged."
  #:args (word))

(define heard "")
(define (note! what) (set! heard (string-append heard what ";")))

(add-hook 'owner-ping-functions (lambda (word) (note! word)))
(add-hook 'tally-counted-functions
          (lambda (buffer words) (note! (string-append "tally " (number->string words)))))

(define-command owner-ping #:effect reversible
  "Run owner-ping-functions with \"ping\"."
  (run-hook-with-args 'owner-ping-functions "ping"))

(define-command owner-heard #:effect reversible
  "Insert what this file's hook functions heard."
  (insert heard))

;; A service answered later: the prompt draws without it, then with it.
(define-function (owner-annotate category candidate)
  #:effect pure
  "A note for the commands whose names start owner-."
  (and (equal? category "command")
       (> (string-length candidate) 6)
       (equal? (substring candidate 0 6) "owner-")
       (string-append "<" candidate ">")))

(provide-service 'annotate 'owner-annotate)

;; A service the core asks while drawing: answered only by pushed data (model R15).
(provide-service 'mode-name 'owner-annotate)

;; Services answered ahead of time.
(define-command owner-push #:effect local
  "Name this buffer's mode Owl and add the URL keyword ow."
  (service-set 'mode-name (current-buffer-id) "Owl")
  (service-set 'url-keywords #f '(("ow" "https://owl.example/?q=%s"))))
