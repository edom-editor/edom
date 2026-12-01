#lang control
;; A file that declares itself a package (decision 0050), for control-test.rkt.

(define-package fixture-pkg #:version "1.2" #:description "A fixture package" #:depends (dired))

(define-command fixture-pkg-go "Insert go." (insert "go"))

(define-setting width 72 "How wide the fixture is." #:type int #:local? #t)
