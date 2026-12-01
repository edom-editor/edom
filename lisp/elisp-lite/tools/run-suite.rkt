#lang racket/base
;; Run a third-party library's own test suite under elisp-lite.
;;
;;   nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt s
;;   nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt dash --quiet
;;   nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt --quiet all
;;
;; `all` runs every suite and loads every load-only library; `suites` and `load-only` run
;; one group.
;;
;; Prints one line per test and a summary line. Exits 0 unless the harness itself breaks (for
;; example the library is missing or does not load).

(require racket/cmdline
         racket/list
         "../suite.rkt"
         "../main.rkt"
         "../out-of-scope.rkt"
         "../unsupported.rkt")

;; Nothing here is a unit test; the suites are checked by tests/suite-test.rkt.
(module test racket/base)

(define quiet? #f)
(define timeout 10)

(define libraries
  (command-line
   #:program "run-suite"
   #:once-each
   [("--quiet") "Only print failures and the summary" (set! quiet? #t)]
   [("--timeout") seconds "Per-test time limit in seconds (default 10)"
                  (set! timeout (string->number seconds))]
   #:args library
   (cond [(equal? library '("all")) (append suite-libraries load-only-libraries)]
         [(equal? library '("suites")) suite-libraries]
         [(equal? library '("load-only")) load-only-libraries]
         [(null? library) (raise-user-error 'run-suite "name a library, or `all`")]
         [else library])))

(define (show oos r)
  (define name (ert-result-name r))
  (case (ert-result-status r)
    [(pass) (unless quiet? (printf "PASS ~a\n" name))]
    [else
     (define reason (assq name oos))
     (printf "~a ~a: ~a~a\n"
             (if reason "OUT-OF-SCOPE" (case (ert-result-status r)
                                         [(fail) "FAIL"] [(timeout) "TIMEOUT"] [(skip) "SKIP"]
                                         [else "ERROR"]))
             name
             (if reason (format "[~a] " (cdr reason)) "")
             (let ([m (ert-result-message r)])
               (if (and quiet? (> (string-length m) 300)) (string-append (substring m 0 300) "...") m)))])
  (flush-output))

(define summaries
  (for/list ([library (in-list libraries)])
    (cond
      [(not (library-available? library))
       (eprintf "run-suite: third_party/~a is missing; run `nix develop -c scripts/fetch-elisp.sh`\n"
                library)
       #f]
      [(member library load-only-libraries)
       (define r (try-load-library library))
       (printf "~a ~a: ~a in ~a s; ~a functions missing\n"
               library (load-report-version r)
               (if (load-report-error r) (format "LOAD-ERROR ~a" (load-report-error r)) "loaded")
               (real->decimal-string (load-report-seconds r) 3)
               (length (load-report-missing r)))
       (unless quiet?
         (for ([m (in-list (load-report-missing r))])
           (define why (unsupported-reason (car m)))
           (printf "  MISSING ~a (~a)~a\n" (car m) (cdr m) (if why (format " [edom: ~a]" why) ""))))
       r]
      [else
       (define summary (run-library-suite library #:timeout timeout
                                          #:on-result (lambda (r) (show (out-of-scope-tests library) r))))
       (for ([e (in-list (suite-summary-load-errors summary))])
         (printf "LOAD-ERROR ~a\n" e))
       (printf "loaded ~a in ~a s; ran tests in ~a s\n"
               library
               (real->decimal-string (suite-summary-load-seconds summary) 3)
               (real->decimal-string (suite-summary-run-seconds summary) 3))
       (print-summary summary)
       summary])))

(when (> (length libraries) 1)
  (printf "\nSUMMARY\n")
  (for ([s (in-list summaries)] #:when (suite-summary? s)) (print-summary s)))
