#lang control
;;; trust.rkt --- docs/guide/07-trust.md, loaded as an init file by
;;; tests/integration/tests/guides.rs.

;; A command of the init file that runs a program: it is yours, and runs it.
(define-command insert-date #:effect external
  "Insert the date, as date(1) prints it."
  (start-process "/bin/date" #:lines? #t
                 #:on-output (lambda (stream line) (insert line))))

;; A fetched package, and what it may use.
(use-package notes-sync
  #:source "github:someone/notes-sync"
  #:grants (network (process "git") (file "~/notes")))

;; Remote control, for edom-ctl: the package is off until declared, then its mode listens.
(use-package remote-control #:custom (remote-control-grants '(processes)))
(remote-control-mode 1)
;; (setopt remote-control-reads #t)   ; let clients read edom too; off, they only act
