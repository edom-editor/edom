#lang racket/base
;; A minimal ERT: ert-deftest, should, should-not, should-error, skip-unless, and a runner that
;; isolates each test.

(require racket/list
         "core.rkt"
         "print.rkt"
         "compile.rkt"
         "macros.rkt")

(provide (protect-out ert-tests
         ert-test-meta
         ert-clear-tests!
         run-ert-tests
         (struct-out ert-result)))

;; Defined tests in definition order: (name . thunk).
(define tests '())
(define (ert-tests) (reverse tests))
(define (ert-clear-tests!) (set! tests '()))

;; name -> (expected-result . tags), from the test's :expected-result and :tags.
(define test-meta (make-hasheq))
(define (ert-test-meta name) (hash-ref test-meta name (lambda () (cons ':passed '()))))

(defprim (edom--ert-define name thunk [expected ':passed] [tags '()])
  (set! tests (cons (cons name thunk) (filter (lambda (t) (not (eq? (car t) name))) tests)))
  (hash-set! test-meta name (cons expected (if (list? tags) tags '())))
  name)
(defprim (ert-delete-all-tests) (ert-clear-tests!) '())
(defprim (ert-test-boundp name) (bool (assq name tests)))

(define-macro (ert-deftest name args . body)
  ;; The docstring is dropped; :expected-result and :tags are kept (their values are forms).
  (define expected ':passed)
  (define tags ''())
  (define forms
    (let loop ([b (if (and (pair? body) (string? (car body)) (pair? (cdr body))) (cdr body) body)])
      (cond [(and (pair? b) (keyword-symbol? (car b)) (pair? (cdr b)))
             (case (car b)
               [(:expected-result) (set! expected (cadr b))]
               [(:tags) (set! tags (cadr b))]
               [else (void)])
             (loop (cddr b))]
            [else b])))
  `(edom--ert-define ',name (function (lambda () ,@forms)) ,expected ,tags))

(define (fail! data) (signal 'ert-test-failed (list data)))

;; A plain function call can report the values of its arguments on failure.
(define (plain-call? form)
  (and (pair? form)
       (symbol? (car form))
       (not (special-form? (car form)))
       (not (function-cell-macro (car form)))
       (proper-list? form)))

(define (expand-should kind form)
  (cond
    [(plain-call? form)
     `(edom--should-call ',kind ',form (function ,(car form)) (list ,@(cdr form)))]
    [else `(edom--should-value ',kind ',form ,form)]))

(define-macro (should form) (expand-should 'should form))
(define-macro (should-not form) (expand-should 'should-not form))

(define (check kind form value detail)
  (define ok? (if (eq? kind 'should) (truthy? value) (not (truthy? value))))
  (if ok?
      value
      (fail! (append (list (list kind form)) detail (list ':value value)))))

(defprim (edom--should-call kind form f args)
  (define value (el-apply f args))
  (check kind form value (list ':form (cons (car form) args))))
(defprim (edom--should-value kind form value)
  (check kind form value '()))

(define-macro (should-error form . keys)
  `(edom--should-error ',form (function (lambda () ,form)) ,@keys))

(defprim (edom--should-error form thunk . keys)
  (define type (plist-lookup keys ':type '()))
  (define exclude-subtypes? (truthy? (plist-lookup keys ':exclude-subtypes '())))
  (define outcome
    (with-handlers ([exn:fail? (lambda (e)
                                 (define-values (sym data) (exn->condition e))
                                 (cons sym data))])
      (funcall thunk)
      #f))
  (unless outcome
    (fail! (list (list 'should-error form) ':fail-reason "did not signal an error")))
  (define types (cond [(null? type) #f] [(pair? type) (list-copy* type)] [else (list type)]))
  (when types
    (define conds (let ([cs (el-get (car outcome) 'error-conditions)])
                    (if (pair? cs) cs (list (car outcome)))))
    (unless (if exclude-subtypes?
                (memq (car outcome) types)
                (ormap (lambda (t) (memq t conds)) types))
      (fail! (list (list 'should-error form)
                   ':condition outcome
                   ':fail-reason "the error signaled did not have the expected type"))))
  outcome)

(define-macro (skip-unless form)
  `(unless ,form (signal 'ert-test-skipped (list ',form))))
(defprim (ert-fail data) (fail! data))
(defprim (ert-skip data) (signal 'ert-test-skipped (list data)))
(define-macro (ert-info _info . body) `(progn ,@body))

;; ---------------------------------------------------------------------------------------------
;; Runner

;; status is 'pass, 'fail, 'error, 'skip or 'timeout; message describes anything but a pass.
(struct ert-result (name status message seconds))

(define (describe-exn e)
  (cond
    [(el-signal? e)
     (define sym (el-signal-symbol e))
     (define data (el-signal-data e))
     (case sym
       [(ert-test-failed) (values 'fail (prin1-to-string (if (pair? data) (car data) data)))]
       [(ert-test-skipped) (values 'skip (prin1-to-string data))]
       [else (values 'error (prin1-to-string (cons sym data)))])]
    [(el-throw? e) (values 'error (format "(no-catch ~a)" (prin1-to-string (el-throw-tag e))))]
    [(exn? e) (values 'error (exn-message e))]
    [else (values 'error (format "~s" e))]))

;; Run one test thunk with a time limit, never letting an exception escape.
(define (run-one name thunk timeout)
  (define meta (ert-test-meta name))
  (cond
    ;; Emacs's own test run leaves out the tests tagged :expensive-test.
    [(memq ':expensive-test (cdr meta))
     (ert-result name 'skip "tagged :expensive-test, which Emacs's `make check' leaves out" 0.0)]
    [else
     (define r (run-one* name thunk timeout))
     ;; A test expected to fail passes when it fails (ERT's "expected" result).
     (if (eq? (car meta) ':failed)
         (if (memq (ert-result-status r) '(fail error))
             (ert-result name 'pass "" (ert-result-seconds r))
             (ert-result name 'fail "passed unexpectedly" (ert-result-seconds r)))
         r)]))

(define (run-one* name thunk timeout)
  (define status 'timeout)
  (define message (format "timed out after ~a s" timeout))
  (define start (current-inexact-milliseconds))
  (define saved-catches (get-active-catches))
  (define saved-depth (get-eval-depth))
  (define worker
    (thread
     (lambda ()
       (with-handlers ([(lambda (e) #t)
                        (lambda (e)
                          (unless (exn:break? e)
                            (define-values (s m) (describe-exn e))
                            (set! status s)
                            (set! message m)))])
         (funcall thunk)
         (set! status 'pass)
         (set! message "")))))
  (unless (sync/timeout timeout worker)
    (break-thread worker)
    (unless (sync/timeout 5 worker) (kill-thread worker)))
  (set-active-catches! saved-catches)
  (set-eval-depth! saved-depth)
  (ert-result name status message (/ (- (current-inexact-milliseconds) start) 1000.0)))

;; Run every defined test (or those whose name satisfies `select`).
(define (run-ert-tests #:timeout [timeout 10] #:select [select (lambda (name) #t)]
                       #:on-result [on-result void])
  (for/list ([t (in-list (ert-tests))] #:when (select (car t)))
    (define r (run-one (car t) (cdr t) timeout))
    (on-result r)
    r))
