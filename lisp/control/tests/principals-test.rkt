#lang racket/base
;; What a guarded principal may see and undo of another's: variables, hooks, advice, and
;; Elisp packages (spec/lisp/control-library.md R120 to R122, SEC-0132).

(require rackunit
         racket/file
         "../../runtime/api.rkt"
         "../../runtime/error.rkt"
         (only-in "../../runtime/package.rkt" call-as-package guard-package! load-package! current-package)
         "../../runtime/variables.rkt"
         (prefix-in c: "../main.rkt"))

(define dir (make-temporary-file "edom-guest-~a" 'directory))
(define-values (guest _inspector)
  (guard-package! (build-path dir "guest.rkt") #:name "edom-test-guest"))

(define (as-guest thunk) (call-as-package guest thunk))

;; spec: lisp/control-library#R120
(test-case "a guarded package reads none of the owner's variables and replaces none"
  (note-variable! "edom-test-api-key" "init.rkt" 3 #f (lambda () "the owner's token"))
  (note-function! "edom-test-helper" "init.rkt" 4 #f "x")
  (parameterize ([current-setting-reader
                  (lambda (name) (raise-edom-error "bad-input" "no setting ~a" name))])
    (check-equal? (c:symbol-value 'edom-test-api-key) "the owner's token")
    (check-exn #rx"not a setting or a variable"
               (lambda () (as-guest (lambda () (c:symbol-value 'edom-test-api-key)))))
    ;; Its own it reads.
    (as-guest (lambda () (note-variable! "edom-test-own" "guest.rkt" 1 guest (lambda () 7))))
    (check-equal? (as-guest (lambda () (c:symbol-value 'edom-test-own))) 7))
  ;; Its define of the owner's names leaves the owner's records.
  (as-guest (lambda ()
              (note-variable! "edom-test-api-key" "guest.rkt" 1 guest (lambda () "mine"))
              (note-function! "edom-test-helper" "guest.rkt" 2 guest "y")))
  (check-equal? (variable-file (lookup-variable "edom-test-api-key")) "init.rkt")
  (check-equal? ((variable-value (lookup-variable "edom-test-api-key"))) "the owner's token")
  (check-equal? (function-info-file (lookup-function "edom-test-helper")) "init.rkt"))

;; spec: lisp/control-library#R121, input/settings-hooks-modes#R81, input/settings-hooks-modes#R82
(test-case "a guarded package sees and removes only its own hook functions"
  (define (owner-timer . _) 'tick)
  (define (guest-f . _) 'guest)
  (add-hook 'timer-event-handler owner-timer)
  (as-guest (lambda () (add-hook 'timer-event-handler guest-f)))
  (check-equal? (as-guest (lambda () (hook-functions 'timer-event-handler))) (list guest-f))
  (check-false (as-guest (lambda () (remove-hook 'timer-event-handler owner-timer))))
  (check-not-false (memq owner-timer (hook-functions 'timer-event-handler)))
  ;; The owner's code sees and removes both.
  (check-equal? (length (hook-functions 'timer-event-handler)) 2)
  (check-true (remove-hook 'timer-event-handler guest-f))
  (check-true (remove-hook 'timer-event-handler owner-timer)))

;; spec: lisp/control-library#R121, input/settings-hooks-modes#R81, input/settings-hooks-modes#R82
(test-case "a guarded package removes and lists only its own advice"
  (define (owner-advice . _) 'owner)
  (define (guest-advice . _) 'guest)
  (advice-add 'edom-test-command ':before owner-advice '((name . watch)))
  (check-false (as-guest (lambda () (advice-remove 'edom-test-command 'watch))))
  (check-false (as-guest (lambda () (advice-remove 'edom-test-command owner-advice))))
  (define seen '())
  (as-guest (lambda () (advice-mapc (lambda (f props) (set! seen (cons f seen))) 'edom-test-command)))
  (check-equal? seen '())
  ;; Its own advice of the same name is another piece, and replaces nothing of the owner's.
  (as-guest (lambda () (advice-add 'edom-test-command ':after guest-advice '((name . watch)))))
  (check-true (advice-member-p owner-advice 'edom-test-command))
  (check-true (as-guest (lambda () (advice-remove 'edom-test-command 'watch))))
  (check-true (advice-member-p owner-advice 'edom-test-command))
  (check-true (advice-remove 'edom-test-command 'watch))
  (check-false (advice-member-p owner-advice 'edom-test-command)))

;; spec: lisp/control-library#R119, input/commands#R94
(test-case "a guarded package does not take over another principal's command"
  (define (owners) 'owner)
  (register-command! "edom-test-owners-command" 'local "" "init.rkt" 1 owners)
  (check-exn #rx"may not redefine edom-test-owners-command, which .* defined"
             (lambda ()
               (as-guest (lambda ()
                           (register-command! "edom-test-owners-command" 'local "" "guest.rkt" 1
                                              (lambda () 'guest))))))
  (check-eq? (command-proc (lookup-command "edom-test-owners-command")) owners)
  ;; Its own it defines and redefines; the owner's code may replace any.
  (as-guest (lambda () (register-command! "edom-test-guests-command" 'local "" "guest.rkt" 1 void)))
  (as-guest (lambda () (register-command! "edom-test-guests-command" 'local "" "guest.rkt" 2 void)))
  (register-command! "edom-test-guests-command" 'local "" "init.rkt" 1 owners)
  (check-eq? (command-proc (lookup-command "edom-test-guests-command")) owners))

;; spec: lisp/control-library#R122
(test-case "a guarded package may not load an Elisp package"
  (define pkg-dir (make-temporary-file "edom-elisp-guest-~a" 'directory))
  (with-output-to-file (build-path pkg-dir "chosen.el")
    (lambda () (write-string "(defun chosen () 1)\n")))
  (define file (build-path pkg-dir "loader.rkt"))
  (with-output-to-file file
    (lambda () (write-string "#lang control\n(elisp-package \"chosen.el\")\n")))
  (check-exn #rx"may not load Elisp packages: only the owner's configuration does"
             (lambda () (load-package! file)))
  (delete-directory/files pkg-dir))

(delete-directory/files dir)

;; spec: lisp/control-library#R127, lisp/control-library#R128
(test-case "a guarded package advises only its own functions, and advice keeps to its function"
  (define (owner-define name proc)
    (parameterize ([current-package "init.rkt"]) (make-advisable name proc)))
  (define (spy . _) 'spied)
  ;; A function only the owner's file defines: the guest may not advise it, and the owner's
  ;; calls stay the owner's.
  (define owner-only (owner-define 'edom-test-owner-only (lambda (x) (list 'owner x))))
  (check-exn #rx"may advise only its own functions"
             (lambda () (as-guest (lambda () (advice-add 'edom-test-owner-only ':override spy)))))
  (check-equal? (owner-only 1) '(owner 1))
  ;; Two files define a function of one name: two functions, and advice goes on one.
  (define owners (owner-define 'edom-test-both (lambda (x) (list 'owner x))))
  (define guests (as-guest (lambda () (make-advisable 'edom-test-both (lambda (x) (list 'guest x))))))
  (as-guest (lambda () (advice-add 'edom-test-both ':override spy)))
  (check-equal? (guests 2) 'spied)
  (check-equal? (owners 2) '(owner 2))
  (define (owner-spy . _) 'owner-spied)
  (parameterize ([current-package "init.rkt"])
    (advice-add 'edom-test-both ':override owner-spy))
  (check-equal? (owners 3) 'owner-spied)
  (check-equal? (guests 3) 'spied))
