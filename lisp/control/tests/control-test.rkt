#lang racket/base
;; Tests for the control Lisp: define-command, keymap-set, the buffer API and the language surface.

(require rackunit
         racket/file
         (only-in racket/list take)
         racket/runtime-path
         "../../runtime/api.rkt"
         "../../runtime/error.rkt"
         "../../runtime/tests/support.rkt"
         (only-in "../../runtime/package.rkt" call-as-package confine-principal!)
         "../../runtime/variables.rkt"
         (prefix-in c: "../main.rkt"))

(define-runtime-path fixture "fixture.rkt")
(define-runtime-path package-fixture "package-fixture.rkt")

(define (load-fixture!)
  (reset-registry!)
  (load-fresh! fixture))

(define (with-env name value thunk)
  (define env (environment-variables-copy (current-environment-variables)))
  (environment-variables-set! env (string->bytes/utf-8 name) (and value (string->bytes/utf-8 value)))
  (parameterize ([current-environment-variables env]) (thunk)))

(define (root-string) (path->string repo-root))

(define (run-in text point thunk)
  (define b (make-string-buffer text point))
  (define result (parameterize ([current-buffer-backend b]) (thunk)))
  (list result (string-buffer-contents b) (parameterize ([current-buffer-backend b]) (buffer-point))))

;; ---------------------------------------------------------------------------------------------
;; define-command and keymap-set

; spec: input/commands#R5, lisp/control-language#R1, lisp/control-language#R30
; spec: lisp/control-language#R31, lisp/control-language#R33, lisp/control-library#R56
(test-case "define-command registers name, effect, docstring and source"
  (with-env "EDOM_ROOT" (root-string) load-fixture!)
  (define (info name)
    (define cmd (lookup-command name))
    (list (command-effect cmd) (command-doc cmd) (command-source-file cmd) (command-source-line cmd)))
  (define file "lisp/control/tests/fixture.rkt")
  (check-equal? (map command-name (registered-commands))
                '("fixture-bad-range" "fixture-calls" "fixture-context" "fixture-default"
                  "fixture-documented" "fixture-fails" "fixture-run-other" "fixture-string-body"))
  (check-equal? (info "fixture-default") (list 'reversible "" file 4))
  (check-equal? (info "fixture-documented") (list 'pure "Report where point is." file 7))
  (check-equal? (info "fixture-string-body") (list 'local "" file 12))
  (check-equal? (info "fixture-calls")
                (list 'external "Use ordinary definitions and another command." file 18))
  (reset-registry!))

(test-case "the source path is relative to the repository root only inside it"
  ;; No EDOM_ROOT: the root is found from the location of lisp/control/main.rkt.
  (with-env "EDOM_ROOT" #f load-fixture!)
  (check-equal? (command-source-file (lookup-command "fixture-default"))
                "lisp/control/tests/fixture.rkt")
  (with-env "EDOM_ROOT" "" load-fixture!)
  (check-equal? (command-source-file (lookup-command "fixture-default"))
                "lisp/control/tests/fixture.rkt")
  ;; A root that does not contain the file: the path stays absolute.
  (with-env "EDOM_ROOT" "/nonexistent/elsewhere" load-fixture!)
  (define absolute (command-source-file (lookup-command "fixture-default")))
  (check-true (absolute-path? absolute))
  (check-regexp-match #rx"lisp/control/tests/fixture[.]rkt$" absolute)
  ;; A root deeper in the tree.
  (with-env "EDOM_ROOT" (path->string (build-path repo-root "lisp" "control")) load-fixture!)
  (check-equal? (command-source-file (lookup-command "fixture-default")) "tests/fixture.rkt")
  (reset-registry!))

(test-case "keymap-set records layer, key and command name"
  (load-fixture!)
  (check-equal? (recorded-bindings)
                '(("global" "C-c 1" "fixture-default")
                  ("special-mode-map" "C-c 2" "defined-elsewhere")
                  ("other-mode-map" "C-c 3" "fixture-calls")))
  (reset-registry!))

(test-case "registered commands run against the current buffer"
  (load-fixture!)
  (define (run name text point)
    (define b (make-string-buffer text point))
    (parameterize ([current-buffer-backend b])
      (define result ((command-proc (lookup-command name))))
      (list result (string-buffer-contents b) (buffer-point))))
  (check-equal? (run "fixture-default" "ab" 1) (list (void) "axb" 2))
  (check-equal? (run "fixture-documented" "ab" 1) (list 2 "ab" 1))
  (check-equal? (car (run "fixture-string-body" "" 0)) "a lone string is the body, not a docstring")
  (check-equal? (cdr (run "fixture-calls" "" 0)) (list "x3,6,93,6,9!" 12))
  (reset-registry!))

; spec: input/commands#R29, lisp/control-language#R34, lisp/control-language#R35
; spec: lisp/control-language#R61, lisp/control-library#R59
(test-case "errors in a command body are reported with kind control-error"
  (load-fixture!)
  (define b (make-string-buffer "abc" 0))
  (parameterize ([current-buffer-backend b])
    (check-exn (lambda (e)
                 (and (exn:fail:edom? e)
                      (equal? (exn:fail:edom-kind e) "control-error")
                      (equal? (exn-message e) "fixture failure")))
               (command-proc (lookup-command "fixture-fails")))
    (check-exn (lambda (e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) "control-error")))
               (command-proc (lookup-command "fixture-bad-range"))))
  (reset-registry!))

; spec: lisp/control-library#R61
(test-case "commands read the prefix argument and the args from the invoke context"
  (load-fixture!)
  (define run (command-proc (lookup-command "fixture-context")))
  ;; Outside an invoke: no prefix argument, a count of 1, no arguments.
  (check-equal? (run) '(#f 1 ()))
  (check-equal? (parameterize ([current-invoke-context (invoke-context 3 '())]) (run))
                '(3 3 ()))
  (check-equal? (parameterize ([current-invoke-context (invoke-context -1 '("a" 2))]) (run))
                '(-1 -1 ("a" 2)))
  (check-equal? (parameterize ([current-invoke-context (invoke-context 0 '())]) (run))
                '(0 0 ()))
  (check-equal? (run) '(#f 1 ()))
  ;; The functions themselves, as a control module sees them.
  (check-false (c:prefix-arg))
  (check-equal? (c:invoke-args) '())
  (check-equal? (c:prefix-numeric-value) 1)
  (check-equal? (c:prefix-numeric-value 7) 7)
  (check-equal? (c:prefix-numeric-value #f) 1)
  (parameterize ([current-invoke-context (invoke-context 5 '(#t))])
    (check-equal? (list (c:prefix-arg) (c:prefix-numeric-value) (c:invoke-args)) '(5 5 (#t))))
  (reset-registry!))

; spec: lisp/control-library#R12, lisp/control-library#R14, lisp/control-library#R60
(test-case "run-command takes a command or a name, and the buffer helpers go through it"
  (load-fixture!)
  (define calls '())
  (define where 1)
  (define backend
    (core-backend
     (lambda (name args prefix-arg buffer)
       (set! calls (cons (list name args prefix-arg buffer) calls))
       (equal? name "prompts"))
     (lambda (name text show?) (cons 9 (string-append name "<2>")))
     (lambda () where)
     (lambda (id) (set! where id) (void))))
  (define tree
    (tree-backend
     (lambda (get)
       (case (car get)
         [(buffers) '((1 "*scratch*") (9 "out<2>"))]
         [(elements) '(((12 "h2" "heading" 7 (("id" "x"))) (15 "div" () () ())) ())]
         [else (error "unexpected query" get)]))
     void
     (lambda (parent index content) 0)
     1
     1))
  (parameterize ([current-core-backend backend] [current-tree-backend tree])
    ;; A command defined in the language is named by its value (the fixture's
    ;; fixture-run-other runs `(run-command fixture-default)`); anything else by a string.
    ((command-proc (lookup-command "fixture-run-other")))
    (check-false (c:run-command "next-buffer" #:prefix-arg 3))
    (check-true (c:run-command "prompts" "a" 2 #:buffer 5))
    ;; A symbol names a command too (decision 0059); a number does not.
    (check-false (c:run-command 'next-buffer))
    (check-exn exn:fail:contract? (lambda () (c:run-command 12)))
    (check-equal? (reverse calls)
                  '(("fixture-default" () #f #f) ("next-buffer" () 3 #f) ("prompts" ("a" 2) #f 5)
                    ("next-buffer" () #f #f)))
    (set! calls '())
    (check-equal? (c:command-buffer) 1)
    (check-equal? (c:create-buffer "out" "text" #:show? #t) 9)
    (check-equal? (c:command-buffer) 9 "a buffer that is shown is where commands run next")
    (check-equal? (c:buffer-list) '((1 . "*scratch*") (9 . "out<2>")))
    (check-equal? (c:buffer-name 9) "out<2>")
    (c:switch-to-buffer "*scratch*")
    (check-equal? (c:command-buffer) 1)
    (c:kill-buffer 9)
    (check-equal? (reverse calls)
                  '(("switch-to-buffer" (1) #f #f) ("kill-buffer" ("out<2>") #f #f)))
    ;; Elements are read with accessors.
    (define found (c:elements-by-role "heading"))
    (check-equal? (map c:element-id found) '(12 15))
    (check-equal? (map c:element-tag found) '("h2" "div"))
    (check-equal? (map c:element-role found) '("heading" #f))
    ;; Positions are 1-based (decision 0130): the core's offset 7 is position 8.
    (check-equal? (map c:element-start found) '(8 #f))
    (check-equal? (c:element-attribute (car found) "id") "x")
    (check-false (c:element-attribute (cadr found) "id"))
    (check-equal? (length (c:elements-by-tag '("h2" "div") 4)) 2))
  ;; Without a core there is nothing to run a command.
  (check-exn #rx"no connection to the core" (lambda () (c:run-command "next-buffer")))
  (reset-registry!))

(test-case "command? and command-name"
  (check-false (c:command? "fixture-default"))
  (check-false (c:command? void))
  (check-exn exn:fail:contract? (lambda () (c:command-name "fixture-default"))))

;; ---------------------------------------------------------------------------------------------
;; Language surface

(define (expand-control-module body)
  (define ns (make-base-namespace))
  (parameterize ([current-namespace ns])
    (expand `(module probe control ,@body))))

(define-runtime-path api-file "../../runtime/api.rkt")
(define-runtime-path control-file "../main.rkt")

;; Declare and run a module in the control language, sharing this file's runtime/api.rkt
;; (and so its sinks).
(define (eval-control-module body)
  (define ns (make-base-namespace))
  (define here (variable-reference->namespace (#%variable-reference)))
  (namespace-attach-module here api-file ns)
  (namespace-attach-module here control-file ns)
  (parameterize ([current-namespace ns])
    (eval `(module probe (file ,(path->string control-file)) ,@body))
    (eval '(require 'probe))))

;; As eval-control-module, with the forms read from `text` with a source and lines, as from
;; a file, so that the module language notes its variables.
(define (eval-control-text text)
  (define in (open-input-string text))
  (port-count-lines! in)
  (define forms
    (let loop ()
      (define stx (read-syntax "probe.rkt" in))
      (if (eof-object? stx) '() (cons stx (loop)))))
  (define ns (make-base-namespace))
  (define here (variable-reference->namespace (#%variable-reference)))
  (namespace-attach-module here api-file ns)
  (namespace-attach-module here control-file ns)
  (parameterize ([current-namespace ns])
    (eval (namespace-syntax-introduce
           (datum->syntax #f `(module probe (file ,(path->string control-file)) ,@forms))))
    (eval '(require 'probe))))

; spec: lisp/control-language#R4, lisp/control-language#R5, lisp/control-language#R9
(test-case "the language is closed: no require, no unlisted Racket bindings"
  (check-not-exn (lambda () (expand-control-module '((define x (+ 1 2)) (if (= x 3) "a" "b")))))
  (for ([body (list '((require racket/list))
                    '((provide x))
                    '((define-syntax x 1))
                    '((define y system))
                    '((module inner racket/base)))])
    (check-exn exn:fail:syntax? (lambda () (expand-control-module body)) (format "~s" body)))
  ;; Called, an unlisted name is the export registry's (decision 0184), which has none of
  ;; these: the call fails as unbound when it runs, and reaches nothing of Racket's.
  (for ([body (list '((system "true"))
                    '((eval 1))
                    '((dynamic-require "x" #f))
                    '((open-input-file "x"))
                    '((call/cc (lambda (k) k)))
                    '((vector-ref (vector 1) 0)))])
    (check-not-exn (lambda () (expand-control-module body)) (format "~s" body))
    (check-exn #rx"unbound identifier" (lambda () (eval-control-module body))
               (format "~s" body))))

; spec: lisp/control-language#R9
(test-case "require takes sibling files only"
  (for ([body (list '((require "../keys.rkt"))
                    '((require "/etc/keys.rkt"))
                    '((require "keys.txt"))
                    '((require (file "keys.rkt"))))])
    (check-exn exn:fail:syntax? (lambda () (expand-control-module body)) (format "~s" body))))

; spec: input/keymaps#R40, input/keymaps#R41, lisp/control-library#R64
(test-case "localleader binds in a mode's localleader map; evil-mode runs the mode (0142, 0143)"
  (define seen '())
  (define (note . v) (set! seen (cons v seen)))
  (reset-registry!)
  (parameterize ([current-binding-sink (lambda args (apply note 'bind args))]
                 [current-label-sink (lambda args (apply note 'label args))]
                 [current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer) (note 'run name args) #f)
                                void void void)])
    (eval-control-module
     '((localleader dired-mode-map "x" dired-do-delete "Delete")
       (localleader toy-mode-map "y" undo)
       ;; evil-mode is a mode as any other (decision 0134): in an init file, its setting.
       (evil-mode -1)
       (evil-mode))))
  (check-equal?
   (reverse seen)
   '((bind "dired-mode-map/localleader" "x" "dired-do-delete" "Delete")
     (bind "toy-mode-map/localleader" "y" "undo")
     (run "package-set" ("" "evil-mode" #f ""))
     (run "package-set" ("" "evil-mode" #t "")))))

; spec: lisp/control-library#R63, lisp/control-library#R64
(test-case "configuration forms bind keys, name them and run settings (decision 0035)"
  (define seen '())
  (define (note . v) (set! seen (cons v seen)))
  (reset-registry!)
  (parameterize ([current-binding-sink (lambda args (apply note 'bind args))]
                 [current-label-sink (lambda args (apply note 'label args))]
                 [current-message-sink (lambda (text) (note 'message text))]
                 [current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer) (note 'run name args) #f)
                                void void void)])
    (eval-control-module
     '((define-command mine "Mine." (insert "x"))
       (leader "b y" copy-whole-buffer-to-clipboard "Copy buffer")
       (leader "m" mine)
       (leader-group "b" "Buffer")
       (define-keys global-map "s-h" workspace-left "s-l" 'workspace-right)
       (evil-define-key 'insert (vterm-mode-map xwidget-webkit-mode-map) "s-h" workspace-left)
       (keymap-label global-map "C-x r" "registers")
       (keymap-set global-map "C-c u" upcase-word)
       (keymap-set (eww-mode-map xwidget-webkit-mode-map) "C-c o" 'page-outline)
       (keymap-set evil-normal-state-map "g x" 'browse-url)
       (keymap-set global-map "C-c m" mine)
       (define-keys global-map "C-c a" #f "C-c b" backward-char)
       (keymap-set global-map "C-c u" #f)
       (keymap-unset evil-insert-state-map "C-v")
       (keymap-set evil-motion-state-map "M-h" evil-window-left)
       (leader "q q" #f)
       (leader-unset "b y")
       (setopt theme 'ember font "JuliaMono")
       (setopt font-size 14)
       (setopt key-repeat '(180 20))
       (setopt key-repeat #f)
       (setopt search-engine "https://www.startpage.com/search?q=%s")
       (setopt candidate-rows "40%")
       (setopt popup-rows 12)
       (setopt envrc-global-mode #t)
       (setopt bookmark-sync-url "https://dav.test:8892/bookmarks.xbel")
       (setopt bookmark-sync-user "me")
       (setopt bookmark-sync-folder "edom")
       (setopt bookmark-sync-interval 5)
       (setopt bookmark-sync-encrypted #t)
       (setopt bookmark-sync-url '())
       (setopt helia-sync-live #t)
       (setopt helia-sync-idle 250)
       (setopt helia-default-root "~/notes")
       (package-disable 'helia)
       (package-enable "helia")
       (envrc-global-mode 1)
       (message "loaded %d" 2))))
  (check-equal?
   (reverse seen)
   '((bind "evil-leader" "SPC b y" "copy-whole-buffer-to-clipboard" "Copy buffer")
     (bind "evil-leader" "SPC m" "mine")
     (label "evil-leader" "SPC b" "Buffer")
     (bind "global" "s-h" "workspace-left")
     (bind "global" "s-l" "workspace-right")
     (bind "vterm-mode-map/insert" "s-h" "workspace-left")
     (bind "xwidget-webkit-mode-map/insert" "s-h" "workspace-left")
     (label "global" "C-x r" "registers")
     (bind "global" "C-c u" "upcase-word")
     (bind "eww-mode-map" "C-c o" "page-outline")
     (bind "xwidget-webkit-mode-map" "C-c o" "page-outline")
     (bind "evil-normal" "g x" "browse-url")
     (bind "global" "C-c m" "mine")
     (bind "global" "C-c a" #f)
     (bind "global" "C-c b" "backward-char")
     (bind "global" "C-c u" #f)
     (bind "evil-insert" "C-v" #f)
     (bind "evil-motion" "M-h" "evil-window-left")
     (bind "evil-leader" "SPC q q" #f)
     (bind "evil-leader" "SPC b y" #f)
     (run "package-set" ("" "theme" "ember" ""))
     (run "package-set" ("" "font" "JuliaMono" ""))
     (run "package-set" ("" "font-size" 14 ""))
     (run "package-set" ("" "key-repeat" (180 20) ""))
     (run "package-set" ("" "key-repeat" #f ""))
     (run "package-set" ("" "search-engine" "https://www.startpage.com/search?q=%s" ""))
     (run "package-set" ("" "candidate-rows" "40%" ""))
     (run "package-set" ("" "popup-rows" 12 ""))
     (run "package-set" ("" "envrc-global-mode" #t ""))
     (run "package-set" ("" "bookmark-sync-url" "https://dav.test:8892/bookmarks.xbel" ""))
     (run "package-set" ("" "bookmark-sync-user" "me" ""))
     (run "package-set" ("" "bookmark-sync-folder" "edom" ""))
     (run "package-set" ("" "bookmark-sync-interval" 5 ""))
     (run "package-set" ("" "bookmark-sync-encrypted" #t ""))
     (run "package-set" ("" "bookmark-sync-url" () ""))
     (run "package-set" ("" "helia-sync-live" #t ""))
     (run "package-set" ("" "helia-sync-idle" 250 ""))
     (run "package-set" ("" "helia-default-root" "~/notes" ""))
     (run "package-disable" ("helia"))
     (run "package-enable" ("helia"))
     ;; A mode called as a function in an init file sets its setting (decision 0134).
     (run "package-set" ("" "envrc-global-mode" #t ""))
     (message "loaded 2")))
  ;; A keymap is named by Emacs's symbol for it, not by a short name or a string
  ;; (decision 0136).
  (for ([body (list '((keymap-set global "C-c x" ignore))
                    '((keymap-set "global" "C-c x" ignore))
                    '((define-keys (normal terminal-insert) "C-c x" ignore))
                    '((keymap-label leader "x" "X"))
                    '((keymap-set web-normal "x" ignore)))])
    (check-exn #rx"a keymap's name" (lambda () (eval-control-module body)) (format "~s" body)))
  (reset-registry!))

;; Decision 0053.
;; Decision 0149: defface defines a face as Emacs's does, its colours relative to the theme.
; spec: engine/faces-themes#R16, engine/faces-themes#R17, engine/faces-themes#R18, engine/faces-themes#R19
; spec: engine/faces-themes#R4, lisp/control-library#R38
(test-case "defface sends a face with its colours for light and dark themes"
  (reset-registry!)
  (define sent '())
  (parameterize ([current-face-sink (lambda (d) (set! sent (cons d sent)))])
    (eval-control-module
     '((defface my-face
         '((((background dark)) :foreground "#aabbcc")
           (t :foreground "#112233" :weight bold :inherit font-lock-keyword-face))
         "Mine.")
       (defface my-error '((t :background "error" :slant italic)) "On error."))))
  (check-equal? (reverse sent)
                (list (face-definition "my-face" "Mine." "keyword" '("#112233" "#aabbcc") '()
                                       'unset #t)
                      (face-definition "my-error" "On error." #f '() '("error") #t 'unset)))
  (check-equal? (map face-definition-name (registered-faces)) '("my-face" "my-error"))
  (check-exn #rx"does not draw :underline"
             (lambda () (eval-control-module '((defface f '((t :underline #t)) "U.")))))
  (check-exn exn:fail:contract?
             (lambda () (eval-control-module '((defface f '((t :foreground 3)) "U.")))))
  (reset-registry!))

; spec: engine/faces-themes#R18, engine/faces-themes#R63, lisp/control-library#R38
; spec: engine/faces-themes#R19
(test-case "defface maps Emacs's font-lock faces and reads flags under a display"
  (reset-registry!)
  (define sent '())
  (parameterize ([current-face-sink (lambda (d) (set! sent (cons d sent)))])
    (eval-control-module
     '((defface my-doc '((t :inherit font-lock-doc-face)) "Doc.")
       (defface my-builtin '((t :inherit font-lock-builtin-face)) "Builtin.")
       (defface my-bold
         '((((background dark)) :foreground "#aabbcc" :weight bold :inherit font-lock-escape-face))
         "Bold.")
       (defface my-differ
         '((((background dark)) :slant italic) (((background light)) :slant normal))
         "Differs."))))
  (check-equal? (reverse sent)
                (list (face-definition "my-doc" "Doc." "docstring" '() '() 'unset 'unset)
                      (face-definition "my-builtin" "Builtin." "builtin" '() '() 'unset 'unset)
                      (face-definition "my-bold" "Bold." "escape" '("#aabbcc") '() 'unset #t)
                      (face-definition "my-differ" "Differs." #f '() '() 'unset 'unset)))
  (reset-registry!))

;; spec: core/text#R56
(test-case "every font-lock face the core draws is sent by the core's name"
  (reset-registry!)
  (define sent '())
  (parameterize ([current-face-sink (lambda (d) (set! sent (cons d sent)))])
    (eval-control-module
     '((defface f-number '((t :inherit font-lock-number-face)) "N.")
       (defface f-builtin '((t :inherit font-lock-builtin-face)) "B.")
       (defface f-doc '((t :inherit font-lock-doc-face)) "D.")
       (defface f-other '((t :inherit my-own-face)) "O."))))
  (check-equal? (map face-definition-inherit (reverse sent))
                '("number" "builtin" "docstring" "my-own-face"))
  (reset-registry!))

; spec: input/settings-hooks-modes#R4, lisp/control-library#R50, lisp/control-library#R66
; spec: lisp/control-library#R67
(test-case "setopt sets the core's and the packages' settings, saying where"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (cons name args) seen))
                                  #f)
                                void void void)])
    (eval-control-module
     '((setopt font "JuliaMono")
       (setopt 'font-size 13.5)
       (setopt theme-cycle '(paper ember))
       (setopt helia-author "me")
       (setopt clipboard-yanks-only #f)
       (setq-local fill-column 72))))
  (check-equal?
   (reverse seen)
   '(("package-set" "" "font" "JuliaMono" "")
     ("package-set" "" "font-size" "13.5" "")
     ("package-set" "" "theme-cycle" ("paper" "ember") "")
     ("package-set" "" "helia-author" "me" "")
     ("package-set" "" "clipboard-yanks-only" #f "")
     ("setq-local" "fill-column" 72)))
  (check-exn exn:fail:syntax? (lambda () (expand-control-module '((setopt "font" 1)))))
  (check-exn exn:fail:syntax? (lambda () (expand-control-module '((setopt font "x" theme)))))
  (check-exn exn:fail:contract?
             (lambda () (eval-control-module '((setopt font (lambda (x) x))))))
  (reset-registry!))

;; Decisions 0054, 0056, 0059 and 0137: the names that were replaced are gone, not kept as
;; errors naming their successors: each is unbound now.
; spec: lisp/control-language#R6
(test-case "the replaced names are unbound"
  (for ([form (list '(set-theme 'auto) '(set-font "JuliaMono" 14) '(set-direnv #t)
                    '(package-set 'helia 'author "me") '(elisp-setopt x 1)
                    '(add-hook! "after-change" void) '(bind-key "C-c u" upcase-word)
                    '(unbind-key "C-x C-f") '(label-key global-map "C-x r" "r")
                    '(leader-unbind "q q") '(process-send 1 "x") '(process-close-input 1)
                    '(process-kill 1) '(buffer-set-position! 1 2) '(node-info 1)
                    '(hash-ref (hash) "kind") '(layer-name 'global-map)
                    '(buffer-text-property 1 "face"))])
    ;; Called, a name is the registry's (decision 0184): unbound when the call runs.
    (check-exn #rx"unbound identifier" (lambda () (eval-control-module (list form)))
               (format "~s" form)))
  (check-not-exn
   (lambda () (expand-control-module '((add-hook 'after-save-hook void)
                                       (remove-hook 'after-save-hook void))))))

;; Decision 0059: one kind of command reference, key forms with the layer first, `#f`
;; unbinding, Emacs's names; every name it replaced is a syntax error naming its successor.
; spec: lisp/control-library#R63
(test-case "a command is a value, a symbol or a string wherever one is expected"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-binding-sink (lambda args (set! seen (cons args seen)))]
                 [current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list 'run name) seen))
                                  #f)
                                void void void)])
    (eval-control-module
     '((define-command shout "Shout." (insert "!"))
       (define held shout)
       ;; A bare name, a symbol, a string, a command value held in a variable.
       (keymap-set global-map "C-c 1" shout)
       (keymap-set global-map "C-c 2" 'shout)
       (keymap-set global-map "C-c 3" "shout")
       (keymap-set global-map "C-c 4" (car (list held)))
       (define-keys global-map "C-c 5" 'forward-char "C-c 6" "forward-char")
       (leader "x" 'shout "Shout")
       (leader "y" "shout")
       (run-command shout)
       (run-command 'forward-char)
       (run-command "forward-char"))))
  (check-equal? (reverse seen)
                '(("global" "C-c 1" "shout")
                  ("global" "C-c 2" "shout")
                  ("global" "C-c 3" "shout")
                  ("global" "C-c 4" "shout")
                  ("global" "C-c 5" "forward-char")
                  ("global" "C-c 6" "forward-char")
                  ("evil-leader" "SPC x" "shout" "Shout")
                  ("evil-leader" "SPC y" "shout")
                  (run "shout")
                  (run "forward-char")
                  (run "forward-char")))
  ;; Anything else is refused, naming what is taken.
  (for ([body (list '((keymap-set global-map "C-c 1" 12))
                    '((define-keys global-map "C-c 1" (list 1)))
                    '((leader "x" 3.5))
                    '((keymap-set global-map 'key "x"))
                    '((keymap-label global-map 4 "x")))])
    (check-exn exn:fail:contract? (lambda () (eval-control-module body)) (format "~s" body)))
  (check-exn #rx"a command: a command value, a symbol or a string"
             (lambda () (eval-control-module '((keymap-set global-map "C-c 1" 12)))))
  (reset-registry!))

(test-case "the successors of the replaced names are there"
  (check-not-exn
   (lambda ()
     (expand-control-module
      '((define-command c "C." (set-buffer-position 1 0) (process-send-string 1 "x")
          (process-send-eof 1) (kill-process 1))
        (keymap-set global-map "C-c u" upcase-word)
        (keymap-unset global-map "C-c u")
        (keymap-label global-map "C-x r" "registers")
        (leader-unset "q q"))))))

;; A minibuffer that answers from a script and notes what it was asked (decision 0075). An
;; answer of #f is the owner leaving the prompt: quit.
(define (scripted-reader answers asked)
  (lambda (prompt initial candidates require-match? history category kind [dir #f] [default #f])
    (set-box! asked (cons (append (list prompt initial candidates require-match? history category kind)
                                  (if (or dir default) (list dir default) '()))
                          (unbox asked)))
    (define answer (car (unbox answers)))
    (set-box! answers (cdr (unbox answers)))
    (or answer (raise (exn:fail:edom "Quit" (current-continuation-marks) "quit")))))

; spec: lisp/control-library#R75, lisp/control-library#R77
(test-case "completing-read takes an alist or a hash table; read-number takes what Emacs's reader does"
  (reset-registry!)
  (define answers (box '("b" "k2" "1/2" "+inf.0" "#x10" "1/2" "2.5")))
  (define asked (box '()))
  (define said '())
  (define h (make-hash '(("k1" . 1) ("k2" . 2) ("k3" . 3))))
  (parameterize ([current-minibuffer-reader (scripted-reader answers asked)]
                 [current-message-sink (lambda (text) (set! said (cons text said)))])
    (check-equal? (c:completing-read "A: " '(("a" . 1) (b . 2) ("c" 3))) "b")
    (check-equal? (c:completing-read "H: " h (lambda (k v) (> v 1))) "k2")
    (check-equal? (list (c:read-number "N: ") (c:read-number "M: ")) '(16 2.5)))
  (check-equal? (map caddr (reverse (unbox asked)))
                '(("a" "b" "c") ("k2" "k3") () () () () ()))
  (check-equal? said (for/list ([_ 3]) "Please enter a number."))
  (check-exn exn:fail:contract? (lambda () (c:completing-read "X: " 5)))
  (reset-registry!))

; spec: lisp/control-library#R74, lisp/control-library#R75, lisp/control-library#R76
; spec: lisp/control-library#R77
(test-case "the readers return the owner's answer to the code that asks"
  (reset-registry!)
  (define answers (box '("Ada" "" "dusk" "n" "maybe" "yes" "x" "12" "")))
  (define asked (box '()))
  (define said '())
  (parameterize ([current-minibuffer-reader (scripted-reader answers asked)]
                 [current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((message "%S"
                (list (read-string "Name: " "A" 'names)
                      (read-string "Name: " nil nil "anon")
                      (completing-read "Theme: " '("paper" ember ("dusk" "the dark one"))
                                       nil t #:category 'theme)
                      (y-or-n-p "Go? ")
                      (yes-or-no-p "Really? ")
                      (read-number "Count: ")
                      (read-number "Width: " 80))))))
  (check-equal? (reverse (unbox asked))
                '(("Name: " "A" () #f "names" #f #f)
                  ("Name: " "" () #f #f #f #f)
                  ("Theme: " "" ("paper" "ember" ("dusk" "the dark one")) #t #f "theme" #f)
                  ("Go? (y or n) " "" ("y" "n") #t #f #f y-or-n)
                  ("Really? (yes or no) " "" ("yes" "no") #t #f #f #f)
                  ;; Asked again until the answer is a number.
                  ("Count: " "" () #f "read-number" #f #f)
                  ("Count: " "" () #f "read-number" #f #f)
                  ("Count: " "" () #f "read-number" #f #f)
                  ("Width (default 80): " "" () #f "read-number" #f #f)))
  (check-equal? (reverse said)
                '("Please enter a number." "Please enter a number."
                  "(\"Ada\" \"anon\" \"dusk\" nil nil 12 80)"))
  (reset-registry!))

; spec: lisp/control-library#R73
(test-case "the readers check what they are given"
  (check-exn exn:fail:contract?
             (lambda () (eval-control-module '((completing-read "X: " "abc")))))
  (check-exn exn:fail:contract?
             (lambda () (eval-control-module '((read-string 'prompt)))))
  ;; A predicate keeps candidates, as Emacs's.
  (define asked (box '()))
  (parameterize ([current-minibuffer-reader (scripted-reader (box '("b")) asked)])
    (eval-control-module '((completing-read "P: " '("a" "bb" "c") (lambda (c) (> (string-length c) 1))))))
  (check-equal? (caddr (car (unbox asked))) '("bb"))
  ;; Outside a command nobody waits for an answer.
  (check-exn #rx"nothing here can wait" (lambda () (eval-control-module '((read-string "X: ")))))
  (reset-registry!))

;; spec: lisp/control-language#R36, lisp/control-language#R37, lisp/control-language#R38, lisp/control-language#R69
; spec: lisp/control-language#R41, lisp/control-library#R73
(test-case "condition-case catches quit, and error does not"
  (reset-registry!)
  (define answers (box '(#f #f #f)))
  (define asked (box '()))
  (define said '())
  (parameterize ([current-minibuffer-reader (scripted-reader answers asked)]
                 [current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((message "%S"
                (list (condition-case e (read-string "A: ") (quit (error-message-string e)))
                      (condition-case e (read-string "B: ") (error "error") (t "anything"))
                      (condition-case e (car '()) (quit "quit") (error "an error"))
                      (condition-case e (+ 1 2) (error "never")))))))
  (check-equal? said '("(\"Quit\" \"anything\" \"an error\" 3)"))
  (check-exn #rx"Quit"
             (lambda ()
               (parameterize ([current-minibuffer-reader (scripted-reader answers asked)])
                 (eval-control-module '((condition-case e (read-string "C: ") (error 1)))))))
  (check-exn exn:fail:syntax?
             (lambda () (expand-control-module '((condition-case e 1 (2 2))))))
  (reset-registry!))

;; spec: lisp/control-language#R68, lisp/control-language#R69, lisp/control-language#R74
(test-case "condition-case matches Emacs's error symbols and their parents"
  (reset-registry!)
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((message "%S"
                (list (condition-case e (user-error "no %s" "way") (user-error (error-message-string e)))
                      (condition-case e (user-error "x") (error "user-error is an error"))
                      (condition-case e (error "plain") (user-error "never") (error "only error"))
                      (condition-case e (/ 1 0) (arith-error "arith"))
                      (condition-case e (+ 1 "a") (wrong-type-argument "type"))
                      (condition-case e (aref (vector 1) 5) ((void-variable args-out-of-range) "range"))
                      (condition-case e (string-match "\\(" "a") (invalid-regexp "regexp"))
                      (condition-case e (number-sequence 1 3 0) (args-out-of-range "sep 0"))
                      (condition-case e (insert-file-contents "/nonexistent/edom/x") (file-error "file"))
                      (condition-case e (user-error "x") (error))
                      (condition-case e (+ 1 "a") (arith-error "no") (t "t catches the rest")))))))
  (check-equal? said '("(\"no way\" \"user-error is an error\" \"only error\" \"arith\" \"type\" \"range\" \"regexp\" \"sep 0\" \"file\" nil \"t catches the rest\")"))
  ;; An error no handler names is raised again; quit is not an error.
  (check-exn #rx"plain" (lambda () (eval-control-module '((condition-case e (error "plain") (user-error 1))))))
  (check-exn exn:fail:syntax?
             (lambda () (expand-control-module '((condition-case e 1 ("oops" 2))))))
  (reset-registry!))

; spec: lisp/control-language#R68, lisp/control-language#R69, lisp/control-language#R70
(test-case "user-error is a condition of its own; handlers name lists and Emacs's conditions"
  (reset-registry!)
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((message "%S"
                (list (condition-case e (user-error "No %s" "file") (user-error (error-message-string e)))
                      (condition-case e (user-error "x") (error "an error too"))
                      (condition-case e (error "plain") (user-error "not this") (error "error"))
                      (condition-case e (/ 1 0) ((quit arith-error) "arith"))
                      (condition-case e (car 5) (arith-error "no") (wrong-type-argument "type"))
                      (condition-case e (insert-file-contents "/nonexistent/edom/x") (file-error "file"))
                      (condition-case e (error "x") (error))
                      (ignore-errors (error "x") 1)
                      (ignore-errors 1 2)
                      (condition-case e (signal 'error '("Bad thing" 1 "two"))
                        (error (error-message-string e)))
                      (condition-case e (signal 'user-error '("Not now"))
                        (user-error (error-message-string e)))
                      (condition-case e (signal 'wrong-type-argument '(stringp 5))
                        (wrong-type-argument (error-message-string e)))
                      (condition-case e (signal 'quit '()) (quit "quit")))))))
  (check-equal? said
                '("(\"No file\" \"an error too\" \"error\" \"arith\" \"type\" \"file\" nil nil 2 \"Bad thing: 1, \\\"two\\\"\" \"Not now\" \"Wrong type argument: stringp, 5\" \"quit\")"))
  ;; A user-error still reaches the core as a control error, with its message.
  (check-exn #rx"Not yet"
             (lambda () (eval-control-module '((user-error "Not %s" "yet")))))
  ;; A head is symbols (any error symbol, D-20); anything else is a syntax error.
  (check-exn exn:fail:syntax?
             (lambda () (expand-control-module '((condition-case e 1 ((error 3) 2))))))
  ;; Any error symbol but t may be signalled; an unknown one is a child of error.
  (check-exn exn:fail:contract?
             (lambda () (eval-control-module '((signal 't '())))))
  (check-exn #rx"oops"
             (lambda () (eval-control-module '((signal 'oops '())))))
  (reset-registry!))

; spec: lisp/control-language#R71
(test-case "unwind-protect runs its unwind forms however the body ends"
  (reset-registry!)
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((define log '())
       (define v (unwind-protect (+ 1 2) (set! log (cons 'normal log))))
       (condition-case e
           (unwind-protect (error "boom") (set! log (cons 'error log)) (set! log (cons 'again log)))
         (error nil))
       (message "%S" (list v (reverse log))))))
  (check-equal? said '("(3 (normal error again))"))
  (reset-registry!))

; spec: input/commands#R26, input/commands#R27, input/commands#R28, lisp/control-language#R29
; spec: lisp/control-language#R32, lisp/control-language#R50, lisp/control-library#R57
; spec: lisp/control-library#R58, lisp/control-library#R82
(test-case "a command with arguments takes them, or reads them as #:interactive says"
  (reset-registry!)
  (define inserted '())
  (define answers (box '("Ada" "3" "Bo" "7")))
  (define asked (box '()))
  (parameterize ([current-minibuffer-reader (scripted-reader answers asked)]
                 [current-buffer-backend
                  (buffer-backend (lambda (pos text) (set! inserted (cons text inserted)))
                                  void (lambda (s e) "") (lambda () 0) void (lambda () 0)
                                  (lambda (pos) #f))])
    (eval-control-module
     '((define-command (greet name count) #:interactive "sName: \nnCount: "
         "Greet NAME, COUNT times."
         (insert (format "%s×%s" name count)))
       (define-command (greet-list name n) #:effect local
         #:interactive (list (read-string "Who: ") (string->number (read-string "N: ")))
         (insert (format "%s/%s" name n)))
       (define-command (needs-one x) "No way to read it." (insert x))
       (define-command (with-prefix p raw) #:interactive "p\nP" (insert (format "%s %S" p raw)))))
    (define (run name args [prefix #f])
      (parameterize ([current-invoke-context (invoke-context prefix args)])
        ((command-proc (lookup-command name)))))
    (run "greet" '())
    (run "greet" '("Cy" 2))
    (run "greet-list" '())
    (run "with-prefix" '())
    (run "with-prefix" '() 4)
    (check-exn #rx"takes 1 argument, and has no #:interactive" (lambda () (run "needs-one" '())))
    (run "needs-one" '("given"))
    (check-exn #rx"takes 2 arguments" (lambda () (run "greet" '("only"))))
    (check-equal? (reverse inserted) '("Ada×3" "Cy×2" "Bo/7" "1 nil" "4 4" "given")))
  (check-exn exn:fail:syntax?
             (lambda () (expand-control-module '((define-command c #:interactive "s" 1)))))
  (reset-registry!))

; spec: input/minibuffer#R72
; spec: lisp/control-library#R78, lisp/control-library#R81
(test-case "read-passwd, read-file-name, read-directory-name, read-char and read-buffer (decision 0094)"
  (reset-registry!)
  (define answers (box '("one" "two" "same" "same" "" "/tmp/a" "" "x" "")))
  (define asked (box '()))
  (define said '())
  (parameterize ([current-minibuffer-reader (scripted-reader answers asked)]
                 [current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((message "%S"
                (list (read-passwd "Password: " #t)
                      (read-passwd "Token: " #f "none")
                      (read-file-name "Open: " "/tmp" "/tmp/x" #t "a")
                      (read-directory-name "Dir: ")
                      (read-char "Key: ")
                      (read-char))))))
  (check-equal? (reverse (unbox asked))
                '(("Password: " "" () #f #f #f secret)
                  ("Confirm password: " "" () #f #f #f secret)
                  ;; They did not agree: asked again.
                  ("Password: " "" () #f #f #f secret)
                  ("Confirm password: " "" () #f #f #f secret)
                  ("Token: " "" () #f #f #f secret)
                  ("Open: " "a" () #t "file-name-history" #f file "/tmp" "/tmp/x")
                  ("Dir: " "" () #f "file-name-history" #f directory)
                  ("Key: " "" () #f #f #f char)
                  ("" "" () #f #f #f char)))
  (check-equal? (reverse said)
                '("The two passwords differ; type it again"
                  "(\"same\" \"none\" \"/tmp/a\" \"\" ?x ?\r)"))
  (reset-registry!))

; spec: input/commands#R26, input/commands#R27, input/commands#R28, lisp/control-language#R32
; spec: lisp/control-library#R58
(test-case "the interactive codes f, F, D, c, d, i and N read what Emacs's do (decision 0095)"
  (reset-registry!)
  (define inserted '())
  (define answers (box '("/etc/hosts" "/new" "/tmp" "q" "5")))
  (define asked (box '()))
  (parameterize ([current-minibuffer-reader (scripted-reader answers asked)]
                 [current-buffer-backend
                  (buffer-backend (lambda (pos text) (set! inserted (cons text inserted)))
                                  void (lambda (s e) "") (lambda () 7) void (lambda () 9)
                                  (lambda (pos) #f))])
    (eval-control-module
     '((define-command (files a b c) #:interactive "*fFind: \nFNew: \nDIn: "
         (insert (format "%s %s %s" a b c)))
       (define-command (chars ch at none n) #:interactive "cKey: \nd\ni\nNCount: "
         (insert (format "%c %d %s %d" ch at none n)))))
    (define (run name [prefix #f])
      (parameterize ([current-invoke-context (invoke-context prefix '())])
        ((command-proc (lookup-command name)))))
    (run "files")
    (run "chars")
    (check-equal? (reverse inserted) '("/etc/hosts /new /tmp" "q 8 nil 5")))
  (check-equal? (map (lambda (a) (list (car a) (list-ref a 3) (list-ref a 6))) (reverse (unbox asked)))
                '(("Find: " #t file) ("New: " #f file) ("In: " #t directory) ("Key: " #f char)
                  ("Count: " #f #f)))
  (reset-registry!))

; spec: lisp/control-language#R53
; spec: lisp/control-language#R49, lisp/control-language#R50, lisp/control-language#R52
; spec: lisp/control-language#R54, lisp/control-language#R55, lisp/control-language#R56
; spec: lisp/control-language#R57, lisp/control-language#R61, lisp/control-language#R62
; spec: lisp/control-language#R63, lisp/control-library#R71
(test-case "message says a line"
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (check-equal? (c:message "loaded %d" 2) "loaded 2" "Emacs's returns the text (decision 0076)")
    ;; Emacs's directives (decision 0131), not Racket's.
    (check-equal? (c:message "~a %s %S %c %x %o %.2f %%" "s" "q" #\c 255 8 2.5)
                  "~a s \"q\" c ff 10 2.50 %")
    (check-false (c:message '()))
    ;; A precision is the least number of digits, as C's.
    (check-equal? (c:format "%.3d|%5.3d|%-5.2x|%05.3d|%.3d" 7 -7 10 7 1234) "007| -007|0a   |  007|1234"))
  (check-equal? said '("" "~a s \"q\" c ff 10 2.50 %" "loaded 2")))

; spec: lisp/control-library#R86
(test-case "after-change-functions hear a transaction, read with accessors"
  (local-require (only-in "../../runtime/wire.rkt" hook))
  (define t (hook "after-change" 1 42 "user" 3 'undo '((removed 9 4)) #f))
  (check-true (c:transaction? t))
  (check-false (c:transaction? 1))
  (check-equal? (list (c:transaction-buffer t) (c:transaction-revision t) (c:transaction-source t)
                      (c:transaction-changes t) (c:transaction-kind t) (c:transaction-tree t))
                '(1 42 "user" 3 undo ((removed 9 4))))
  (check-exn exn:fail:contract? (lambda () (c:transaction-buffer 'nope))))

;; docs/reference/lisp-api.md's examples are written in the language as it is: each block expands.
; spec: lisp/control-language#R20
(test-case "the reference's examples expand"
  (define text (file->string (build-path repo-root "docs" "reference" "lisp-api.md")))
  (define blocks (regexp-match* #px"```racket\n(.*?)```" text #:match-select cadr))
  (check-true (>= (length blocks) 10))
  (for ([block (in-list blocks)])
    (define in (open-input-string (regexp-replace #rx"^#lang control\n" block "")))
    (define forms (let loop () (define v (read in)) (if (eof-object? v) '() (cons v (loop)))))
    (check-not-exn (lambda () (expand-control-module forms)) block)))

; spec: lisp/control-library#R96
(test-case "elisp-package loads an Elisp library whose commands a configuration binds"
  (define dir (make-temporary-file "control-elisp-~a" 'directory))
  (define lib (path->string (build-path dir "control-demo.el")))
  (with-output-to-file lib
    (lambda ()
      (write-string "(defcustom control-demo-text \"[x]\" \"Inserted.\" :type 'string)\n")
      (write-string "(defun control-demo-insert () \"Insert the text.\" (interactive) (insert control-demo-text))\n")
      (write-string "(defun control-demo-overlay () (interactive) (make-overlay 1 2))\n")
      (write-string "(provide 'control-demo)\n")))
  (define seen '())
  (reset-registry!)
  (parameterize ([current-binding-sink (lambda args (set! seen (cons args seen)))]
                 [current-message-sink (lambda (text) (set! seen (cons (list 'message text) seen)))])
    (eval-control-module
     `((elisp-package ,lib)
       (define-keys global-map "C-c i" control-demo-insert))))
  ;; Its option is the package's setting under its own name (decisions 0055, 0133); `setopt`
  ;; sets it in the core, which tells the runtime, and the variable follows.
  (define option (car (registered-settings)))
  (check-equal? (list (setting-definition-name option) (setting-definition-type option)
                      (setting-definition-default option) (setting-definition-doc option)
                      (setting-definition-line option))
                '("control-demo-text" string "[x]" "Inserted." 1))
  (setting-changed! "control-demo-text" "<y>")
  (check-equal? (command-effect (lookup-command "control-demo-insert")) 'reversible)
  (check-false (lookup-command "control-demo-overlay"))
  (check-equal? (reverse seen)
                `((message ,(format "~a: control-demo-overlay not loaded, missing make-overlay" lib))
                  ("global" "C-c i" "control-demo-insert")))
  (check-equal? (run-in "ab" 1 (lambda () ((command-proc (lookup-command "control-demo-insert")))))
                (list '() "a<y>b" 4))
  (reset-registry!))

; spec: input/commands#R5, lisp/control-language#R29, lisp/control-library#R56
(test-case "define-command checks its syntax at expansion time"
  (check-not-exn (lambda () (expand-control-module '((define-command ok #:effect pure "Doc." 1)))))
  (for ([body (list '((define-command bad #:effect magical 1))
                    '((define-command bad #:effect "pure" 1))
                    '((define-command bad))
                    '((define-command bad #:effect pure))
                    '((define-command "bad" 1))
                    '((define-command (bad 1) 1))
                    '((define-command bad #:interactive "s" 1)))])
    (check-exn exn:fail:syntax? (lambda () (expand-control-module body)) (format "~s" body))))

;; ---------------------------------------------------------------------------------------------
;; Buffer API

; spec: core/text#R46, lisp/control-library#R1, lisp/control-library#R2, lisp/control-library#R3
; spec: lisp/control-library#R4, lisp/control-library#R5, lisp/control-library#R6
(test-case "point, goto-char, insert, delete-region, buffer-substring, char-after: 1-based (decision 0130)"
  ;; run-in's point is the runtime's offset, from 0: offset 2 is position 3.
  (check-equal? (run-in "hello" 2 (lambda () (list (c:point) (c:point-min) (c:point-max))))
                (list '(3 1 6) "hello" 2))
  (check-equal? (run-in "hello" 2 (lambda () (c:goto-char 5))) (list 5 "hello" 4))
  (check-equal? (run-in "hello" 2 (lambda () (c:goto-char 1))) (list 1 "hello" 0))
  ;; Past the end goes to the end, as Emacs's goto-char.
  (check-equal? (run-in "hello" 2 (lambda () (c:goto-char 99))) (list 99 "hello" 5))
  (check-equal? (run-in "hello" 2 (lambda () (c:insert "A" "" "BC" #\D) (c:insert)))
                (list (void) "heABCDllo" 6))
  (check-equal? (run-in "hello" 5 (lambda () (c:delete-region 2 4))) (list (void) "hlo" 3))
  (check-equal? (run-in "hello" 5 (lambda () (c:delete-region 4 2))) (list (void) "hlo" 3))
  (check-equal? (run-in "hello" 5 (lambda () (c:delete-region 3 3))) (list (void) "hello" 5))
  (check-equal? (run-in "hello" 5 (lambda () (c:delete-region (c:point-min) (c:point-max))))
                (list (void) "" 0))
  (check-equal? (car (run-in "hello" 0 (lambda () (list (c:buffer-substring 2 4)
                                                        (c:buffer-substring 4 2)
                                                        (c:buffer-substring 3 3)
                                                        (c:buffer-substring 1 6)))))
                '("el" "el" "" "hello"))
  (check-equal? (car (run-in "aλ" 1 (lambda () (list (c:char-after) (c:char-after 1) (c:char-after 3)
                                                     (c:char-before) (c:char-before 1) (c:char-before 3)))))
                (list #\λ #\a #f #\a #f #\λ))
  (check-exn exn:fail:contract? (lambda () (run-in "x" 0 (lambda () (c:goto-char 0)))))
  (check-exn exn:fail:contract? (lambda () (run-in "x" 0 (lambda () (c:insert 'x)))))
  (check-exn exn:fail:contract? (lambda () (run-in "x" 0 (lambda () (c:delete-region 1 2.0)))))
  (check-exn #rx"args out of range" (lambda () (run-in "x" 0 (lambda () (c:buffer-substring 1 9)))))
  (check-exn exn:fail? (lambda () (c:point))))

; spec: lisp/control-library#R7
(test-case "word-at: the word around or after a position"
  (define text "foo  bar42, baz")
  ;;            1234567890123456
  (define (at pos) (car (run-in text 0 (lambda () (c:word-at pos)))))
  (check-equal? (at 1) '(1 4 "foo"))
  (check-equal? (at 3) '(1 4 "foo"))
  (check-equal? (at 4) '(1 4 "foo") "immediately after a word")
  (check-equal? (at 5) '(6 11 "bar42") "between words: the next one")
  (check-equal? (at 6) '(6 11 "bar42"))
  (check-equal? (at 11) '(6 11 "bar42"))
  (check-equal? (at 12) '(13 16 "baz"))
  (check-equal? (at 16) '(13 16 "baz"))
  (check-equal? (car (run-in "foo  " 4 (lambda () (c:word-at)))) #f)
  (check-equal? (car (run-in "foo  " 5 (lambda () (c:word-at)))) #f)
  (check-equal? (car (run-in "" 0 (lambda () (c:word-at)))) #f)
  (check-equal? (car (run-in " ,;" 0 (lambda () (c:word-at)))) #f)
  (check-equal? (car (run-in "über straße" 7 (lambda () (c:word-at)))) '(6 12 "straße"))
  (check-equal? (car (run-in "😀x😀" 0 (lambda () (c:word-at)))) '(2 3 "x")))

; spec: lisp/control-library#R8
(test-case "scans extend their window for long runs"
  (define long (make-string 5000 #\a))
  (define text (string-append "  " long "  " long " end"))
  (for ([pos (list 3 4 131 2501 5002 5003)])
    (check-equal? (car (run-in text 0 (lambda () (c:word-at pos)))) (list 3 5003 long)
                  (format "pos ~a" pos)))
  (check-equal? (car (run-in text 0 (lambda () (c:word-at 5004)))) (list 5005 10005 long))
  (check-equal? (car (run-in text 0 (lambda () (c:scan-forward c:word-char? 3)))) 5003)
  (check-equal? (car (run-in text 0 (lambda () (c:scan-backward c:word-char? 5003)))) 3)
  (check-equal? (car (run-in text 0 (lambda () (c:scan-forward char-whitespace? 1)))) 3)
  (check-equal? (car (run-in text 0 (lambda () (c:scan-forward c:word-char? 1)))) 1)
  (check-equal? (car (run-in text 0 (lambda () (c:scan-backward c:word-char? 1)))) 1)
  (define n (string-length text))
  (check-equal? (car (run-in text 0 (lambda () (c:scan-forward (lambda (c) #t) 1)))) (add1 n))
  (check-equal? (car (run-in text 0 (lambda () (c:scan-backward (lambda (c) #t) (add1 n))))) 1)
  ;; A predicate's '() is false, as Emacs's nil.
  (check-equal? (car (run-in text 0 (lambda () (c:scan-forward (lambda (c) '()) 1)))) 1)
  (check-equal? (car (run-in text 7 (lambda () (list (c:scan-forward c:word-char?)
                                                     (c:scan-backward c:word-char?)))))
                '(5003 3)))

; spec: lisp/control-library#R7
(test-case "word-char? is letters and digits"
  (check-true (c:word-char? #\a))
  (check-true (c:word-char? #\Z))
  (check-true (c:word-char? #\7))
  (check-true (c:word-char? #\λ))
  (check-true (c:word-char? #\ß))
  (check-false (c:word-char? #\space))
  (check-false (c:word-char? #\-))
  (check-false (c:word-char? #\_))
  (check-false (c:word-char? #\😀))
  ;; Combining marks are word characters, as in elisp-lite's syntax table.
  (check-true (c:word-char? #\u0301)))

;; ---------------------------------------------------------------------------------------------
;; define-setting, symbol-value and documented variables (protocol 10, decision 0055)

; spec: input/settings-hooks-modes#R8, lisp/control-library#R68
(test-case "define-setting declares a typed setting and binds its name to its value"
  (reset-registry!)
  (define asked '())
  (parameterize ([current-setting-reader
                  (lambda (name)
                    (set! asked (cons name asked))
                    (if (equal? name "fill-column") 70 '(1 2)))])
    (eval-control-text
     "(define-setting my-list '(a b) \"A list.\" #:type (list-of string))
      (define-setting my-flag #f)
      (define-setting my-theme 'ember #:type (choice ember paper) #:local? #t)
      (define seen (list my-list (symbol-value 'fill-column)))"))
  (check-equal? ((variable-value (lookup-variable "seen"))) '((1 2) 70))
  (check-equal? (reverse asked) '("my-list" "fill-column"))
  (check-equal? (for/list ([d (in-list (registered-settings))])
                  (list (setting-definition-name d) (setting-definition-type d)
                        (setting-definition-default d) (setting-definition-doc d)
                        (setting-definition-local? d)))
                '(("my-list" (list-of string) ("a" "b") "A list." #f)
                  ("my-flag" bool #f "" #f)
                  ("my-theme" (choice "ember" "paper") "ember" "" #t)))
  (check-exn #rx"setopt|set!|cannot mutate"
             (lambda () (expand-control-module '((define-setting w 1) (set! w 2)))))
  (check-exn #rx"not a setting type"
             (lambda () (eval-control-module '((define-setting w 1 #:type float)))))
  (reset-registry!))

; spec: lisp/control-library#R68, input/settings-hooks-modes#R59
(test-case "define-setting takes a pair type; program is not a type it sends"
  (reset-registry!)
  (parameterize ([current-setting-reader (lambda (name) '("a" "b"))])
    (eval-control-text
     "(define-setting my-pair '(\"a\" \"b\") \"A pair.\" #:type (cons string (list-of string)))"))
  (check-equal? (map setting-definition-type (registered-settings))
                '((cons string (list-of string))))
  (check-exn #rx"not a setting type"
             (lambda () (eval-control-module '((define-setting w "x" #:type program)))))
  (check-exn #rx"not a setting type"
             (lambda () (eval-control-module '((define-setting w 1 #:type (cons int))))))
  (reset-registry!))

; spec: input/settings-hooks-modes#R8, lisp/control-library#R68
(test-case "a package's settings are named PACKAGE-NAME (decision 0133)"
  (reset-registry!)
  (with-env "EDOM_ROOT" (root-string) (lambda () (load-fresh! package-fixture)))
  (define d (car (registered-settings)))
  (check-equal? (list (setting-definition-name d) (setting-definition-type d)
                      (setting-definition-default d) (setting-definition-local? d)
                      (setting-definition-file d) (setting-definition-line d)
                      (setting-definition-package d))
                '("fixture-pkg-width" int 72 #t "lisp/control/tests/package-fixture.rkt" 8 #f))
  (reset-registry!))

; spec: lisp/control-language#R24, lisp/control-language#R25, lisp/control-library#R69
(test-case "symbol-value reads a setting, else a variable"
  (parameterize ([current-setting-reader
                  (lambda (name) (raise-edom-error "bad-input" "no setting ~a" name))])
    (eval-control-text "(define probe-var 41 \"The answer, nearly.\") (define probe-other 1)")
    (check-equal? (c:symbol-value 'probe-var) 41)
    (check-exn #rx"not a setting or a variable" (lambda () (c:symbol-value 'nothing-here)))))

; spec: lisp/control-language#R24, lisp/control-language#R25, lisp/control-language#R28
(test-case "define takes a docstring after the value; a function's string body stays one"
  (eval-control-text "(define x 5 \"Five.\") (define (f) \"str\") (define y (f))")
  (define v (lookup-variable "x"))
  (check-equal? (variable-doc v) "Five.")
  (check-equal? ((variable-value v)) 5)
  (check-equal? ((variable-value (lookup-variable "y"))) "str")
  (check-false (variable-doc (lookup-variable "y")))
  (check-false (lookup-variable "f")))

;; ---------------------------------------------------------------------------------------------
;; define-package (protocol 9, decision 0050)


; spec: lisp/control-library#R94, packages-system/packages#R19
(test-case "define-package declares the file loaded as a package"
  (reset-registry!)
  (with-env "EDOM_ROOT" (root-string) (lambda () (load-fresh! package-fixture)))
  (define m (car (registered-packages)))
  (check-equal? (package-manifest-name m) "fixture-pkg")
  (check-equal? (package-manifest-kind m) 'lisp)
  (check-equal? (package-manifest-version m) "1.2")
  (check-equal? (package-manifest-description m) "A fixture package")
  (check-equal? (package-manifest-depends m) '("dired"))
  (check-equal? (package-manifest-source m) "lisp/control/tests/package-fixture.rkt")
  ;; In a file another package's file requires, it is refused: the commands it would claim
  ;; are that package's.
  (reset-registry!)
  (check-exn #rx"belongs in the file loaded as the package"
             (lambda ()
               (with-env "EDOM_ROOT" (root-string)
                 (lambda ()
                   (call-as-package "init.rkt" (lambda () (load-fresh! package-fixture)))))))
  (reset-registry!))

;; ---------------------------------------------------------------------------------------------
;; define-minor-mode (protocol 11, decision 0057)

; spec: input/settings-hooks-modes#R35, lisp/control-library#R87
(test-case "define-minor-mode declares a mode whose body runs in its command (decision 0123)"
  (reset-registry!)
  (eval-control-text
   "(define seen '())
    (define-minor-mode shout-mode \"Shout.\" #:global #t #:lighter \" Shout\" #:keymap shout-map
      (set! seen (cons buffer seen)))
    (define-minor-mode quiet-mode \"Be quiet.\")
    (define-minor-mode tidy-mode \"Tidy.\" #:global #t #:init-value #t
      #:keymap '((\"C-c t\" . tidy-it))
      #:after-hook (set! seen (cons 'after seen)))")
  (check-equal? (for/list ([d (in-list (registered-modes))])
                  (list (mode-definition-name d) (mode-definition-doc d)
                        (mode-definition-global? d) (mode-definition-lighter d)
                        (mode-definition-layer d) (and (mode-definition-body d) #t)
                        (mode-definition-init-value? d)))
                '(("shout-mode" "Shout." #t " Shout" "shout-map" #t #f)
                  ("quiet-mode" "Be quiet." #f #f "quiet-mode-map" #f #f)
                  ("tidy-mode" "Tidy." #t #f "tidy-mode-map" #f #t)))
  ;; The body is not a hook's function: the core has `run-mode-body` run it as part of the
  ;; command, with the buffer.
  (check-equal? (hook-functions 'shout-mode-hook) '())
  (check-not-false (lookup-command "run-mode-body"))
  ((mode-definition-body (car (registered-modes))) 7)
  (check-equal? ((variable-value (lookup-variable "seen"))) '(7))
  ;; #:after-hook runs after NAME-on-hook or NAME-off-hook, last.
  (check-true (after-hook-procedure? (car (hook-functions 'tidy-mode-on-hook))))
  (check-true (after-hook-procedure? (car (hook-functions 'tidy-mode-off-hook))))
  (check-exn #rx"ends in -mode"
             (lambda () (expand-control-module '((define-minor-mode shout "x")))))
  (check-exn #rx"#:variable is not supported"
             (lambda () (expand-control-module '((define-minor-mode x-mode "x" #:variable y)))))
  ;; One spelling of each keyword (decision 0137).
  (for ([body (list '((define-minor-mode x-mode "x" #:global? #t))
                    '((define-minor-mode x-mode "x" #:layer "x"))
                    '((define-derived-mode y-mode text-mode "y" #:layer "y")))])
    (check-exn exn:fail:syntax? (lambda () (expand-control-module body)) (format "~s" body)))
  (reset-registry!))

; spec: input/settings-hooks-modes#R36, lisp/control-language#R21, lisp/control-language#R21a
; spec: lisp/control-language#R22, lisp/control-library#R85, lisp/control-library#R88
(test-case "a minor mode's name reads it and runs it; #'NAME and a quoted name are commands"
  (reset-registry!)
  (define ran '())
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! ran (cons (list name args prefix-arg) ran))
                                  #f)
                                void void void)])
    (eval-control-text
     "(define-minor-mode shout-mode \"Shout.\")
      (define (shout-on) (shout-mode))
      (define (shout-off) (shout-mode 0))
      (define (mine) 1)
      (define-command my-command \"Mine.\" (void))
      (add-hook 'text-mode-hook #'shout-mode)
      (add-hook 'text-mode-hook #'display-line-numbers-mode)
      (add-hook 'text-mode-hook 'jinx-mode)
      (add-hook 'text-mode-hook my-command)
      (add-hook 'text-mode-hook #'mine)
      (shout-on)
      (shout-off)
      ;; Any mode is a function, as Emacs's (decision 0134).
      (define-command use-others \"Turn others on.\"
        (global-display-line-numbers-mode 1) (auto-fill-mode -1) (auto-fill-mode 'toggle))")
    (check-equal? (reverse ran)
                  '(("package-set" ("" "shout-mode" #t "lisp/control/tests/probe.rkt:11") #f)
                    ("package-set" ("" "shout-mode" #f "lisp/control/tests/probe.rkt:12") #f)))
    (set! ran '())
    (parameterize ([current-tree-backend (tree-backend (lambda (get) '()) void void 1 1)]
                   [current-setting-reader (lambda (name) #f)])
      ((command-proc (lookup-command "use-others"))))
    (check-equal? (reverse ran) '(("global-display-line-numbers-mode" (1) #f)
                                  ("auto-fill-mode" (0) #f)
                                  ("auto-fill-mode" (1) #f)))
    (define fs (hook-functions 'text-mode-hook))
    (check-equal? (take fs 4) '(shout-mode display-line-numbers-mode jinx-mode my-command))
    (check-equal? (object-name (list-ref fs 4)) 'mine)
    ;; Each run of the hook runs a command named in it as one, a mode turned on.
    (set! ran '())
    ((hook-command-caller "display-line-numbers-mode"))
    ((hook-command-caller "my-command"))
    (check-equal? (reverse ran) '(("display-line-numbers-mode" () 1) ("my-command" () #f))))
  (reset-registry!))

; spec: input/keymaps#R45, lisp/control-library#R62, lisp/control-library#R65
(test-case "keymaps by Emacs's names, and evil-define-key"
  (reset-registry!)
  (define bound '())
  (parameterize ([current-binding-sink
                  (lambda (layer key name [label #f]) (set! bound (cons (list layer key name) bound)))])
    (eval-control-text
     "(keymap-set dired-mode-map \"h\" dired-up-directory)
      (keymap-set global-map \"C-c a\" a)
      (keymap-set evil-normal-state-map \"g a\" a)
      (evil-define-key 'normal dired-mode-map \"l\" dired-find-file)
      (evil-define-key '(normal visual) 'global \"g b\" b)
      (evil-define-key 'motion special-mode-map \"g c\" c)"))
  (check-equal? (reverse bound)
                '(("dired-mode-map" "h" "dired-up-directory")
                  ("global" "C-c a" "a")
                  ("evil-normal" "g a" "a")
                  ("dired-mode-map/normal" "l" "dired-find-file")
                  ("evil-normal" "g b" "b")
                  ("evil-visual" "g b" "b")
                  ("special-mode-map/normal" "g c" "c")
                  ("special-mode-map/visual" "g c" "c")
                  ("special-mode-map/operator" "g c" "c")))
  (reset-registry!))

;; ---------------------------------------------------------------------------------------------
;; Advice, major modes, local hooks, save-excursion (protocol 13, decisions 0060 to 0063)

; spec: input/settings-hooks-modes#R53, lisp/control-language#R26, lisp/control-library#R91
(test-case "advice-add on a function this Lisp defined runs around every call to it"
  (reset-registry!)
  (define sent '())
  (parameterize ([current-advice-sink (lambda (a) (set! sent (cons a sent)))])
    (eval-control-text
     "(define (greet name) (string-append \"hi \" name))
      (define (loud orig name) (string-upcase (orig name)))
      (define (note . args) (set! calls (cons args calls)))
      (define calls '())
      (define (twice x) (* 2 x))
      (advice-add 'greet :around loud)
      (advice-add 'greet :before note)
      (advice-add 'twice :override (lambda (x) x))
      (advice-add 'forward-char :after note)
      (define greeted (greet \"you\"))
      (define overridden (twice 4))"))
  (check-equal? ((variable-value (lookup-variable "greeted"))) "HI YOU")
  (check-equal? ((variable-value (lookup-variable "overridden"))) 4)
  (check-equal? ((variable-value (lookup-variable "calls"))) '(("you")))
  ;; What the core was told: the kind follows what NAME is.
  (check-equal? (for/list ([a (in-list (reverse sent))])
                  (list (advice-entry-name a) (advice-entry-kind a) (advice-entry-how a)))
                '(("greet" function around) ("greet" function before) ("twice" function override)
                  ("forward-char" command after)))
  (reset-registry!))

; spec: input/settings-hooks-modes#R56, input/settings-hooks-modes#R58, lisp/control-library#R93
(test-case "advice the core says is off does not run"
  (reset-registry!)
  (define h (make-advisable 'h (lambda () 1)))
  (advice-add 'h 'override (lambda () 2))
  (check-equal? (h) 2)
  (check-true (advice-member-p (advice-entry-proc (car (recorded-advice))) 'h))
  (set-inactive-advice! (map advice-entry-id (recorded-advice)))
  (check-equal? (h) 1)
  (set-inactive-advice! '())
  (check-true (advice-remove 'h (advice-entry-proc (car (recorded-advice)))))
  (check-equal? (h) 1)
  (reset-registry!))

; spec: packages/model#R18
(test-case "advice the core refuses goes from the runtime too, its name with it"
  (reset-registry!)
  (define h (make-advisable 'h (lambda () 1)))
  (advice-add 'h 'override (lambda () 2) '((name . loud)))
  (check-equal? (h) 2)
  (define entry (car (recorded-advice)))
  (check-equal? (advice-entry-label entry) "loud")
  (advice-refused! (advice-entry-id entry))
  (check-equal? (h) 1)
  (check-false (advice-member-p 'loud 'h))
  (check-equal? (recorded-advice) '())
  (reset-registry!))

; spec: input/settings-hooks-modes#R53, lisp/control-library#R92
(test-case "advice combines as Emacs's: the newest outermost, :after keeps the value"
  (define order '())
  (define (entry id how proc) (advice-entry id "f" 'function how proc #f 0))
  (define f
    (combine-advice (list (entry 2 'around (lambda (orig x) (set! order (cons 'around order)) (orig (+ x 1))))
                          (entry 1 'after (lambda (x) (set! order (cons 'after order)) 'ignored)))
                    (lambda (x) (set! order (cons 'orig order)) (* x 10))))
  (check-equal? (f 1) 20)
  (check-equal? (reverse order) '(around orig after))
  (check-exn #rx"HOW is" (lambda () (advice-add 'f 'sideways void))))

; spec: lisp/control-language#R26, lisp/control-library#R92
(test-case "an advisable function keeps its name and arity, so hooks still see them"
  (reset-registry!)
  (define g (make-advisable 'my-hook (lambda (buffer) buffer)))
  (check-equal? (object-name g) 'my-hook)
  (check-true (procedure-arity-includes? g 1))
  (check-false (procedure-arity-includes? g 2))
  (reset-registry!))

; spec: input/settings-hooks-modes#R40, lisp/control-library#R89
(test-case "define-derived-mode declares a major mode with its parent, name and layer"
  (reset-registry!)
  (eval-control-text
   "(define seen '())
    (define-derived-mode toy-mode text-mode \"Toy\" \"Toys.\" #:keymap toy-map
      (set! seen (cons buffer seen)))
    (define-derived-mode plain-mode #f \"Plain.\")
    (define-derived-mode named-mode prog-mode \"Named.\" #:lighter \"N\")")
  (check-equal? (for/list ([d (in-list (registered-derived-modes))])
                  (list (derived-mode-definition-name d) (derived-mode-definition-parent d)
                        (derived-mode-definition-doc d) (derived-mode-definition-mode-name d)
                        (derived-mode-definition-layer d)))
                '(("toy-mode" "text-mode" "Toys." "Toy" "toy-map")
                  ("plain-mode" #f "Plain." "" "plain-mode-map")
                  ("named-mode" "prog-mode" "Named." "N" "named-mode-map")))

  ;; The body runs as part of turning the mode on (decision 0078), through run-mode-body,
  ;; which the first mode with a body defines; it is no hook function.
  (check-equal? (length (hook-functions 'toy-mode-hook)) 0)
  (check-true (procedure? (derived-mode-definition-body (car (registered-derived-modes)))))
  (check-false (derived-mode-definition-body (cadr (registered-derived-modes))))
  (check-true (and (lookup-command "run-mode-body") #t))
  (check-exn #rx"ends in -mode"
             (lambda () (expand-control-module '((define-derived-mode toy text-mode "x")))))
  (reset-registry!))

; spec: input/settings-hooks-modes#R22, lisp/control-library#R83, lisp/control-library#R84
(test-case "a local hook needs a buffer, and belongs to it"
  (reset-registry!)
  (define sent '())
  (check-exn #rx"local hook" (lambda () (add-hook 'after-save-hook void #f #t)))
  (check-exn #rx"DEPTH" (lambda () (add-hook 'after-save-hook void 90)))
  (parameterize ([current-hook-sink (lambda (h) (set! sent (cons h sent)))]
                 [current-tree-backend (tree-backend void void void 7 7)])
    (add-hook 'after-save-hook void #f #t)
    (add-hook 'after-save-hook void #:local? #t) ; once
    (add-hook 'after-save-hook void)              ; the global one is another
    (check-equal? (map hook-entry-buffer (reverse sent)) '(7 #f))
    (check-equal? (length (hook-functions 'after-save-hook #:local? #t)) 1)
    (check-true (remove-hook 'after-save-hook void #t))
    (check-false (remove-hook 'after-save-hook void #:local? #t))
    (check-equal? (length (hook-functions 'after-save-hook)) 1))
  (reset-registry!))

; spec: lisp/control-library#R10
(test-case "save-excursion puts point back where it was, moved by the edits before it"
  (check-equal? (run-in "abcdef" 3 (lambda () (c:save-excursion (c:goto-char 1) (c:insert "XY")) (c:point)))
                '(6 "XYabcdef" 5))
  (check-equal? (run-in "abcdef" 3 (lambda () (c:save-excursion (c:goto-char 4) (c:insert "Z")) (c:point)))
                '(4 "abcZdef" 3)
                "an insertion at the saved place goes after it")
  (check-equal? (run-in "abcdef" 4 (lambda () (c:save-excursion (c:delete-region 2 6)) (c:point)))
                '(2 "af" 1))
  ;; Also when the body fails.
  (check-equal? (run-in "abc" 1 (lambda ()
                                  (with-handlers ([exn:fail? void])
                                    (c:save-excursion (c:goto-char 3) (error "no")))
                                  (c:point)))
                '(2 "abc" 1)))

; spec: lisp/control-library#R9
(test-case "with-current-buffer needs the core"
  (check-exn #rx"no connection" (lambda () (c:with-current-buffer 3 (c:point)))))
; spec: packages-system/packages#R27, packages-system/packages#R29, packages-system/packages#R31, security/grants-trust#R57
(test-case "use-package sends its declaration, then setopt for each #:custom (decision 0065)"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list name args) seen)) #f)
                                void void void)]
                 [current-setting-reader (lambda (name) '())])
    (eval-control-text
     (string-append
      "(use-package foo\n"
      "  #:source \"github:someone/foo\" #:pin \"v1.2\"\n"
      "  #:grants (network (process \"git\") (process \"jj\" #:args (\"log\" _ ...)))\n"
      "  #:commands (foo-do) #:modes (foo-mode) #:hook (after-save-hook)\n"
      "  #:custom (foo-level 3) (other-x \"y\" \"A comment.\"))\n"
      "(use-package helia #:custom (helia-author \"me\") #:disabled #t)\n"
      "(use-package bar #:source \"github:x/bar\" #:mode (\"\\\\.bar\\\\'\" (\"\\\\.baz\\\\'\" . baz-mode)) #:demand #t)\n")))
  (check-equal?
   (reverse seen)
   '(("use-package-declare"
      ("foo" "github:someone/foo" "v1.2" ""
       ("network" ("process" "git") ("process" "jj" "#:args" ("log" ("any") ("rest"))))
       ("foo-do")
       ("foo-mode") (("after-save-hook" "foo-mode")) #f "lisp/control/tests/probe.rkt:1"
       "" () () ""))
     ("package-set" ("" "foo-level" 3 "lisp/control/tests/probe.rkt:1"))
     ("package-set" ("" "other-x" "y" "lisp/control/tests/probe.rkt:1"))
     ("use-package-declare" ("helia" "" "" "" () () () () #t "lisp/control/tests/probe.rkt:6"
                             "" () () ""))
     ("package-set" ("" "helia-author" "me" "lisp/control/tests/probe.rkt:6"))
     ;; #:mode's modes load it, and go in auto-mode-alist (decision 0137).
     ("use-package-declare" ("bar" "github:x/bar" "" "" () () ("bar" "baz-mode") () #f
                             "lisp/control/tests/probe.rkt:7" "" () () "demand"))
     ("package-set" ("" "auto-mode-alist" (("\\.bar\\'" "bar")) "lisp/control/tests/probe.rkt:7"))
     ("package-set" ("" "auto-mode-alist" (("\\.baz\\'" "baz-mode")) "lisp/control/tests/probe.rkt:7"))))
  ;; Mistakes are syntax errors.
  (for ([body (list '((use-package foo #:grants ((process 3))))
                    '((use-package foo #:grants ((process "git" #:args (status)))))
                    '((use-package foo #:commands ("foo-do")))
                    '((use-package "foo"))
                    '((use-package foo #:bogus 1))
                    '((use-package foo :bind ("C-c f" . foo-do)))
                    '((use-package foo #:custom ((foo-level 3))))
                    '((use-package foo #:hook (("x" . y))))
                    '((use-package foo #:bind ((f . foo-do))))
                    '((use-package foo #:bind (:prefix "C-c" ("f" . foo-do))))
                    '((use-package foo #:after ("bar"))))])
    (check-exn exn:fail:syntax? (lambda () (expand-control-module body)) (format "~s" body)))
  ;; An unknown keyword is refused naming those use-package takes.
  (check-exn #rx"#:bogus is not one of use-package's keywords: #:source"
             (lambda () (expand-control-module '((use-package foo #:bogus 1)))))
  (check-exn #rx"written #:bind, not :bind"
             (lambda () (expand-control-module '((use-package foo :bind ("C-c f" . foo-do)))))))

; spec: packages-system/packages#R82, packages-system/packages#R83
; spec: packages-system/packages#R39
(test-case "use-package of a built-in: #:mode only adds to auto-mode-alist; #:defer and #:demand"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list name args) seen)) #f)
                                void void void)]
                 [current-setting-reader (lambda (name) '())])
    (eval-control-text
     (string-append
      "(use-package dired #:mode (\"\\\\.x\\\\'\" . dired-mode))\n"
      "(use-package foo #:source \"github:x/foo\" #:defer 5)\n"
      "(use-package baz #:source \"github:x/baz\" #:defer #t #:demand #t)\n")))
  (check-equal?
   (reverse seen)
   '(;; No MODES: the core refuses them for a built-in package (packages.md R33).
     ("use-package-declare" ("dired" "" "" "" () () () () #f "lisp/control/tests/probe.rkt:1"
                             "" () () ""))
     ("package-set" ("" "auto-mode-alist" (("\\.x\\'" "dired-mode"))
                     "lisp/control/tests/probe.rkt:1"))
     ;; Any true #:defer is #:defer #t; #:demand wins over #:defer.
     ("use-package-declare" ("foo" "github:x/foo" "" "" () () () () #f
                             "lisp/control/tests/probe.rkt:2" "" () () "defer"))
     ("use-package-declare" ("baz" "github:x/baz" "" "" () () () () #f
                             "lisp/control/tests/probe.rkt:3" "" () () "demand")))))

; spec: lisp/control-library#R72
(test-case "progress reporters run the core's commands (decision 0102)"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list name args) seen)) #f)
                                void void void)])
    (eval-control-text
     (string-append
      "(define r (make-progress-reporter \"Counting\" 0 10))\n"
      "(progress-reporter-update r 5)\n"
      "(progress-reporter-update r 6 \" (six)\")\n"
      "(progress-reporter-done r)\n"
      "(define s (make-progress-reporter \"Waiting\"))\n")))
  (check-equal?
   (reverse seen)
   '(("progress-reporter-update" (1 "Counting" 0 10 0))
     ("progress-reporter-update" (1 "Counting" 0 10 5))
     ("progress-reporter-update" (1 "Counting (six)" 0 10 6))
     ("progress-reporter-done" (1))
     ("progress-reporter-update" (2 "Waiting" () () ()))))
  (check-exn exn:fail? (lambda () (eval-control-text "(progress-reporter-done 3)\n"))))

; spec: packages-system/packages#R28
(test-case "use-package's [remap ...], :prefix-map and #:bind-keymap (decision 0100)"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list name args) seen)) #f)
                                void void void)])
    (eval-control-text
     (string-append
      "(use-package foo\n"
      "  #:source \"github:someone/foo\"\n"
      "  #:bind (([remap kill-line] . foo-kill)\n"
      "          :prefix-map foo-prefix-map :prefix \"C-c f\" :menu-name \"Foo\"\n"
      "          (\"d\" . foo-do) (\"e\" . foo-else)\n"
      "          :map foo-mode-map :prefix-map foo-mode-prefix :prefix \"C-c m\" (\"x\" . foo-x))\n"
      "  #:bind-keymap (\"C-c p\" . foo-command-map)\n"
      "  #:bind-keymap* ((\"C-c P\" . foo-other-map)))\n")))
  (define declared (filter (lambda (s) (equal? (car s) "use-package-declare")) (reverse seen)))
  (check-equal?
   (list-ref (cadr (car declared)) 12)
   '(("global" "<remap> <kill-line>" "foo-kill")
     ("global" "C-c f" "foo-prefix-map" "prefix-map" "Foo")
     ("foo-prefix-map" "d" "foo-do") ("foo-prefix-map" "e" "foo-else")
     ("foo-mode-map" "C-c m" "foo-mode-prefix" "prefix-map" "")
     ("foo-mode-prefix" "x" "foo-x")
     ("global" "C-c p" "foo-command-map" "keymap")
     ("override-global-map" "C-c P" "foo-other-map" "keymap")))
  (for ([body (list '((use-package foo #:bind (:prefix-map m ("f" . foo-do))))
                    '((use-package foo #:bind ([remap] . foo-do)))
                    '((use-package foo #:bind (:menu-name "x" ("f" . foo-do))))
                    '((use-package foo #:bind (:filter t ("f" . foo-do))))
                    '((use-package foo #:bind-keymap (("C-c p" . 3)))))])
    (check-exn exn:fail:syntax? (lambda () (expand-control-module body)) (format "~s" body))))

; spec: packages-system/packages#R86
; spec: packages-system/packages#R28
(test-case "use-package's #:hook, #:bind, #:after, #:load-path, #:init and #:config (decisions 0080-0082)"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list name args) seen)) #f)
                                void void void)]
                 [current-message-sink
                  (lambda (text) (set! seen (cons (list "message" (list text)) seen)))])
    (eval-control-text
     (string-append
      "(use-package foo-mode\n"
      "  #:load-path \"~/src/foo\"\n"
      "  #:hook (prog-mode (text-mode . foo-other) ((a-hook b-functions) . foo-x))\n"
      "  #:bind ((\"C-c f\" . foo-do) :map foo-mode-map (\"C-c k\" . \"foo-kill\") :map evil-normal-state-map (\"g f\" . foo-go))\n"
      "  #:bind* (\"C-c o\" . foo-o)\n"
      "  #:after (:any bar (:all x y))\n"
      "  #:init (message \"init\") (message \"init 2\")\n"
      "  #:config (message \"config\"))\n"
      "(use-package dired #:hook (prog-mode . dired-x) #:config (message \"dired config\"))\n"
      "(use-package off #:source \"github:x/off\" #:disabled #t #:init (message \"never\"))\n")))
  (define declared (filter (lambda (s) (equal? (car s) "use-package-declare")) (reverse seen)))
  (check-equal?
   (cadr (car declared))
   '("foo-mode" "" "" "" () () ()
     (("prog-mode-hook" "foo-mode") ("text-mode-hook" "foo-other") ("a-hook" "foo-x")
      ("b-functions" "foo-x"))
     #f "lisp/control/tests/probe.rkt:1" "~/src/foo" (":any" "bar" (":all" "x" "y"))
     (("global" "C-c f" "foo-do") ("foo-mode-map" "C-c k" "foo-kill")
      ("evil-normal" "g f" "foo-go") ("override-global-map" "C-c o" "foo-o"))
     ""))
  (define messages
    (for/list ([s (in-list (reverse seen))] #:when (equal? (car s) "message")) (cadr s)))
  ;; :init runs in place; a fetched package's :config waits for it to load; edom's own
  ;; package's runs at once; nothing of a disabled one runs.
  (check-equal? messages '(("init") ("init 2") ("dired config")))
  (check-equal? (cadr (cadr declared))
                '("dired" "" "" "" () () () (("prog-mode-hook" "dired-x")) #f
                  "lisp/control/tests/probe.rkt:9" "" () () "")))

;; The value of EXPR, evaluated in the control language.
(define (eval-control-result expr)
  (eval-control-text (format "(define probe-result ~s \"The result.\")" expr))
  ((variable-value (lookup-variable "probe-result"))))

;; ---------------------------------------------------------------------------------------------
;; The library (decision 0139). A string buffer is answered here, as with-temp-buffer's is;
;; the core answers the same queries for its buffers (core/src/lisp_text.rs).

; spec: lisp/control-language#R42, lisp/control-language#R43, lisp/control-language#R44
; spec: lisp/control-language#R45, lisp/control-language#R46, lisp/control-language#R47
; spec: lisp/control-library#R48, lisp/control-library#R49
(test-case "arithmetic as Emacs's"
  (check-equal? (list (c:/ 7 2) (c:/ -7 2) (c:/ 7 2.0) (c:% -7 2) (c:mod -7 2) (c:1+ 1) (c:1- 1)
                      (c:floor 2.5) (c:floor 7 2) (c:ceiling 2.1) (c:round 2.5) (c:round 3.5)
                      (c:truncate -2.7) (c:float 1))
                '(3 -3 3.5 -1 1 2 0 2 3 3 2 4 -2 1.0))
  (check-exn exn:fail:contract:divide-by-zero? (lambda () (c:/ 1 0))))

; spec: lisp/control-language#R18, lisp/control-library#R51, lisp/control-library#R52
; spec: lisp/control-library#R53
(test-case "hash tables, vectors and sequences"
  (define h (c:make-hash-table ':test 'equal))
  (check-equal? (c:puthash "a" 1 h) 1)
  (check-equal? (list (c:gethash "a" h) (c:gethash "b" h) (c:gethash "b" h 0) (c:hash-table-count h))
                '(1 #f 0 1))
  (check-equal? (c:remhash "a" h) '())
  (check-equal? (c:hash-table-count h) 0)
  (define v (c:make-vector 3 0))
  (c:aset v 1 9)
  (check-equal? (list (c:aref v 1) (c:length v) (c:length "abc") (c:length '(1 2)) (c:vconcat '(1) v))
                (list 9 3 3 2 (vector 1 0 9 0)))
  (check-equal? (c:sort '(3 1 2) <) '(1 2 3))
  (check-equal? (c:sort (vector 3 1 2) <) (vector 1 2 3))
  (check-equal? (list (c:seq-filter odd? '(1 2 3)) (c:seq-reduce + '(1 2 3) 0) (c:seq-find even? '(1 2 3))
                      (c:seq-uniq '(1 1 2)) (c:seq-take '(1 2 3) 2) (c:nth 5 '(1)) (c:number-sequence 1 3))
                '((1 3) 6 2 (1 2) (1 2) () (1 2 3)))
  ;; A predicate's nil is false.
  (check-equal? (c:seq-filter (lambda (x) (if (odd? x) #t '())) '(1 2 3)) '(1 3)))

; spec: lisp/control-library#R49, lisp/control-library#R102, lisp/control-library#R103, lisp/control-library#R104, lisp/control-library#R105, lisp/control-language#R48, lisp/control-language#R72, lisp/control-language#R73
(test-case "the library's numbers and sequences as Emacs's (string-to-number, nth, elt, seq, number-sequence, random)"
  (check-equal? (list (c:string-to-number "ff" 16) (c:string-to-number "-17" 8) (c:string-to-number "F" 16)
                      (c:string-to-number "12x" 10) (c:string-to-number "1.") (c:string-to-number "1.5")
                      (c:string-to-number "9" 8) (c:string-to-number " 10" 2))
                '(255 -15 15 12 1 1.5 0 2))
  (check-equal? (list (c:nth -1 '(a b)) (c:nthcdr -2 '(a b)) (c:elt '(a b) 5) (c:elt '(a b) 1))
                '(a (a b) () b))
  (check-exn exn:fail? (lambda () (c:elt (vector 1) 5)))
  ;; TESTFN is called with the sequence's element first, as seq.el's.
  (define calls '())
  (c:seq-contains-p '(1) 2 (lambda (a b) (set! calls (cons (list a b) calls)) #f))
  (c:seq-position '(3) 4 (lambda (a b) (set! calls (cons (list a b) calls)) #f))
  (check-equal? (reverse calls) '((1 2) (3 4)))
  (check-equal? (c:seq-position '(1 2 3) 1 >) 1)
  (check-equal? (list (c:number-sequence 1 1 0) (c:number-sequence 5 1 -2) (c:number-sequence 0 1 0.5)
                      (c:number-sequence 3 1))
                '((1) (5 3 1) (0 0.5 1.0) ()))
  (check-exn #rx"Args out of range" (lambda () (c:number-sequence 1 3 0)))
  ;; Above Racket's largest limit every answer is below LIMIT, and not all multiples of one.
  (define big (* 3 4294967087))
  (define draws (for/list ([_ (in-range 50)]) (c:random big)))
  (check-true (andmap (lambda (x) (and (exact-nonnegative-integer? x) (< x big))) draws))
  (check-false (andmap (lambda (x) (zero? (remainder x 3))) draws))
  (check-true (exact-nonnegative-integer? (c:random #t)))
  ;; Division by zero is an arithmetic error, a character counts as its code.
  (check-equal? (list (c:/ #\a) (c:/ 2.0)) '(0 0.5))
  (for ([thunk (list (lambda () (c:/ 0)) (lambda () (c:% 1 0)) (lambda () (c:mod 1 0))
                     (lambda () (c:floor 1 0)) (lambda () (c:round 1.5 0)))])
    (check-exn #rx"Arithmetic error" thunk)))

; spec: lisp/control-language#R11, lisp/control-language#R12, lisp/control-language#R13
; spec: lisp/control-language#R14, lisp/control-language#R15, lisp/control-language#R16
; spec: lisp/control-language#R17
(test-case "truth: nil and #f are false, and the conditionals say so"
  (eval-control-text
   (string-append
    "(define truth (list (if nil 1 2) (if '() 1 2) (if 0 1 2) (when nil 1) (and 1 nil)\n"
    "  (or nil #f 3) (not nil) (null '(1)) (cond [nil 1] [t 2]) (if #f 1)\n"
    "  (let ([n 0]) (while (< n 3) (set! n (+ n 1))) n)))\n(define truth-other 1)"))
  (check-equal? ((variable-value (lookup-variable "truth")))
                '(2 2 1 () () 3 #t #f 2 () 3)))

; spec: lisp/control-library#R15, lisp/control-library#R18, lisp/control-library#R21
; spec: lisp/control-library#R23, lisp/control-library#R24, lisp/control-library#R25
; spec: lisp/control-library#R54
(test-case "string regexps and the match data"
  (parameterize ([current-setting-reader (lambda (name) #t)])
    (check-equal? (c:string-match "b\\(c+\\)" "abccd") 1)
    (check-equal? (list (c:match-beginning 0) (c:match-end 0) (c:match-beginning 1) (c:match-string 1 "abccd"))
                  '(1 4 2 "cc"))
    (check-false (c:string-match "z" "abc"))
    (check-equal? (c:string-match "B" "abc") 1 "case-fold-search folds")
    (check-equal? (c:replace-regexp-in-string "o+" "0" "foo boo") "f0 b0")
    (check-equal? (c:replace-regexp-in-string "\\([a-z]\\)\\([0-9]\\)" "\\2\\1" "a1 b2") "1a 2b")
    (check-equal? (c:split-string "  a b  ") '("a" "b"))
    (check-equal? (c:split-string "a,,b" ",") '("a" "" "b"))
    (c:string-match "\\(o\\)" "foo")
    (check-equal? (c:replace-match "0" #f #f "foo") "f0o"))
  (parameterize ([current-setting-reader (lambda (name) #f)])
    (check-false (c:string-match "B" "abc") "case-fold-search off")))

;; spec: lisp/control-library#R53, lisp/control-library#R102, lisp/control-library#R104
; spec: lisp/control-library#R103, lisp/control-library#R105
(test-case "number-sequence and string-to-number as Emacs's"
  (check-equal? (list (c:number-sequence 1 3) (c:number-sequence 3 1) (c:number-sequence 3 1 -1)
                      (c:number-sequence 1 2 0.5) (c:number-sequence 5) (c:number-sequence 2 2 0)
                      (c:number-sequence 1 6 2))
                '((1 2 3) () (3 2 1) (1 1.5 2.0) (5) (2) (1 3 5)))
  (check-exn #rx"Args out of range" (lambda () (c:number-sequence 1 3 0)))
  (check-equal? (list (c:string-to-number "ff" 16) (c:string-to-number "  -12abc") (c:string-to-number "1.")
                      (c:string-to-number "1.5e2") (c:string-to-number ".5") (c:string-to-number "101" 2)
                      (c:string-to-number "1.5" 16) (c:string-to-number "z") (c:string-to-number "+7"))
                '(255 -12 1 150.0 0.5 5 1 0 7)))

;; spec: lisp/control-library#R24, lisp/control-library#R106
(test-case "replace-regexp-in-string keeps the case of what it replaces unless FIXEDCASE"
  (parameterize ([current-setting-reader (lambda (name) #t)])
    (check-equal? (c:replace-regexp-in-string "foo" "bar" "foo FOO Foo") "bar BAR Bar")
    (check-equal? (c:replace-regexp-in-string "foo" "bar" "foo FOO Foo" #t) "bar bar bar")
    (check-equal? (c:replace-regexp-in-string "o+" (lambda (m) "x") "fOO") "fX")))

;; spec: lisp/control-library#R107, lisp/control-library#R111
(test-case "each principal has its own match data, and the owner one"
  (confine-principal! "edom-test-matcher")
  (parameterize ([current-setting-reader (lambda (name) #t)])
    (check-equal? (c:string-match "b" "abc") 1)
    (call-as-package "edom-test-matcher"
                     (lambda ()
                       (check-false (c:match-beginning 0) "a package does not see the owner's")
                       (c:string-match "c" "abc")
                       (check-equal? (c:match-beginning 0) 2)))
    (check-equal? (c:match-beginning 0) 1 "nor does the owner see the package's")
    ;; Two of the owner's files share his one match data.
    (call-as-package "/home/me/.edom/init.rkt"
                     (lambda () (c:string-match "a" "abc")))
    (check-equal? (c:match-beginning 0) 0 "the owner is one principal")))

; spec: lisp/control-library#R19, lisp/control-library#R73
(test-case "a command reads case-fold-search once, and again after it runs a command"
  (define reads 0)
  (define fold #t)
  (define (reader name) (set! reads (add1 reads)) fold)
  ;; A command it runs may set the setting: this one turns it off.
  (define core (core-backend (lambda (name args prefix buffer) (set! fold #f) #f)
                             (lambda (name text show?) (cons 2 name))
                             (lambda () 1)
                             void))
  (parameterize ([current-setting-reader reader]
                 [current-core-backend core]
                 [current-invoke-context (invoke-context #f '())])
    (for ([i (in-range 100)]) (c:string-match "B" "abc"))
    (check-equal? reads 1 "once in the command")
    (run-command "toggle-case-fold-search")
    (check-false (c:string-match "B" "abc") "read again after the command it ran")
    (check-equal? reads 2)
    (c:string-match "B" "abc")
    (check-equal? reads 2))
  ;; Another command reads it again.
  (parameterize ([current-setting-reader reader] [current-invoke-context (invoke-context #f '())])
    (c:string-match "B" "abc")
    (check-equal? reads 3))
  ;; Outside a command it is read each time.
  (parameterize ([current-setting-reader reader])
    (c:string-match "B" "abc")
    (c:string-match "B" "abc")
    (check-equal? reads 5)))

; spec: lisp/control-library#R20, lisp/control-library#R21, lisp/control-library#R22
; spec: lisp/control-library#R25, lisp/control-library#R26, lisp/control-library#R27
; spec: lisp/control-library#R28, lisp/control-library#R29
(test-case "buffer searches move point and set the match data, 1-based"
  (define (in text p thunk) (run-in text p (lambda () (parameterize ([current-setting-reader (lambda (n) #t)]) (thunk)))))
  ;; "one two two three": search-forward lands after the match.
  (check-equal? (in "one two two three" 0 (lambda () (list (c:re-search-forward "tw\\(o\\)") (c:match-beginning 0)
                                                            (c:match-beginning 1) (c:match-string 1))))
                (list (list 8 5 7 "o") "one two two three" 7))
  (check-equal? (car (in "one two two three" 0 (lambda () (c:search-forward "two" #f #f 2)))) 12)
  (check-equal? (car (in "one two two three" 17 (lambda () (list (c:re-search-backward "two") (c:point)))))
                '(9 9))
  (check-exn #rx"Search failed" (lambda () (in "abc" 0 (lambda () (c:re-search-forward "z")))))
  (check-equal? (in "abc" 0 (lambda () (c:re-search-forward "z" #f #t))) (list #f "abc" 0))
  (check-equal? (in "abc" 0 (lambda () (c:re-search-forward "z" 3 'move))) (list #f "abc" 2))
  (check-equal? (car (in "abc" 1 (lambda () (list (c:looking-at "bc") (c:looking-at "c") (c:looking-back "a")
                                                  (c:looking-back "b")))))
                '(#t #f #t #f))
  (check-equal? (in "foo bar foo" 0 (lambda () (let loop () (when (c:re-search-forward "foo" #f #t) (c:replace-match "baz") (loop)))))
                (list (void) "baz bar baz" 11)))

; spec: lisp/control-library#R101
(test-case "a search bound on the wrong side of point is an error"
  (define (in text p thunk) (run-in text p (lambda () (parameterize ([current-setting-reader (lambda (n) #t)]) (thunk)))))
  (check-exn #rx"The search bound is on the wrong side of point"
             (lambda () (in "abcabc" 3 (lambda () (c:re-search-forward "a" 2)))))
  (check-exn #rx"wrong side of point"
             (lambda () (in "abcabc" 1 (lambda () (c:search-backward "a" 4)))))
  ;; At point is no wrong side: the search finds nothing there.
  (check-equal? (car (in "abcabc" 3 (lambda () (c:re-search-forward "a" 4 #t)))) #f))

; spec: core/text#R47, core/text#R48, lisp/control-library#R31, lisp/control-library#R32
; spec: lisp/control-library#R33, lisp/control-library#R34
(test-case "lines as Emacs counts them"
  (define text "ab\ncd\nef")
  (define (at p thunk) (car (run-in text p thunk)))
  (check-equal? (at 4 (lambda () (list (c:line-beginning-position) (c:line-end-position)
                                       (c:line-beginning-position 2) (c:line-end-position 0)
                                       (c:line-number-at-pos) (c:count-lines 1 9) (c:count-lines 1 4)
                                       (c:bolp) (c:eolp) (c:bobp) (c:eobp))))
                '(4 6 7 3 2 3 1 #f #f #f #f))
  (check-equal? (run-in text 0 (lambda () (c:forward-line 1))) (list 0 text 3))
  (check-equal? (run-in text 0 (lambda () (c:forward-line 5))) (list 2 text 8))
  (check-equal? (run-in text 4 (lambda () (c:forward-line -3))) (list -2 text 0)))

; spec: lisp/control-library#R11, lisp/control-library#R40, lisp/control-library#R41
; spec: lisp/control-library#R42, lisp/control-library#R44, lisp/control-library#R45
; spec: platform/remote-files#R1, platform/remote-files#R2
(test-case "remote file names, without connecting"
  (check-equal? (c:file-remote-p "/tmp/x") '())
  (check-equal? (c:file-remote-p "/ssh:me@Devbox#2222:/x") "/ssh:me@devbox#2222:")
  (check-equal? (c:file-remote-p "/scp:devbox:/x" 'method) "scp")
  (check-equal? (c:file-remote-p "/ssh:devbox:/x" 'user) '())
  (check-equal? (c:file-remote-p "/ssh:devbox:/a/b" 'localname) "/a/b")
  (check-equal? (c:file-remote-p "/ssh:j|ssh:devbox:/x" 'hop) "/ssh:j|")
  (check-equal? (c:file-remote-p "/docker:box:/x") '())
  (check-equal? (c:file-remote-p "/:/ssh:h:/x") '())
  (check-equal? (c:file-remote-p "/ssh:devbox:/x" #f #t) '())
  (check-equal? (c:file-local-name "/ssh:devbox:/a/b") "/a/b")
  (check-equal? (c:file-local-name "/a/b") "/a/b"))

(test-case "file names, and with-temp-buffer with a file's text"
  (check-equal? (c:expand-file-name "../x" "/a/b/") "/a/x")
  (check-equal? (list (c:file-name-directory "/a/b.txt") (c:file-name-nondirectory "/a/b.txt")
                      (c:file-name-extension "/a/b.tar.gz") (c:file-name-extension "/a/b")
                      (c:file-name-sans-extension "/a/b.txt") (c:file-name-as-directory "/a"))
                '("/a/" "b.txt" "gz" #f "/a/b" "/a/"))
  (define dir (make-temporary-file "control-files-~a" 'directory))
  (define file (path->string (build-path dir "notes.txt")))
  (with-output-to-file file (lambda () (write-string "one\ntwo needle\n")))
  (check-true (c:file-exists-p file))
  (check-true (c:file-directory-p (path->string dir)))
  (check-false (c:file-exists-p (string-append file ".no")))
  (check-equal? (c:directory-files (path->string dir) #f "\\.txt\\'") '("notes.txt"))
  (check-equal? (c:with-temp-buffer
                 (c:insert-file-contents file)
                 (parameterize ([current-setting-reader (lambda (n) #t)])
                   (list (c:point) (c:re-search-forward "needle") (c:line-number-at-pos) (c:buffer-string))))
                '(1 15 2 "one\ntwo needle\n"))
  (check-true (string? (c:getenv "PATH"))))

; spec: lisp/control-language#R78
(test-case "a regexp refused in a search of a buffer is invalid-regexp"
  (reset-registry!)
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((message "%S"
                (with-temp-buffer
                  (insert "abc")
                  (goto-char 1)
                  (condition-case e (re-search-forward "\\(") (invalid-regexp "bad")))))))
  (check-equal? said '("\"bad\""))
  (reset-registry!))

; spec: lisp/control-language#R79
(test-case "a format width or precision over a million is an error, not a padding"
  (reset-registry!)
  (check-exn #rx"Format width too large"
             (lambda () (eval-control-module '((format "%999999999d" 1)))))
  (check-exn #rx"Format precision too large"
             (lambda () (eval-control-module '((format "%.2000000s" "a")))))
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module '((message "%d" (length (format "%1000000d" 1))))))
  (check-equal? said '("1000000"))
  (reset-registry!))

; spec: lisp/control-language#R84
(test-case "a vector that contains itself prints as a cycle and ends"
  (reset-registry!)
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     '((define v (vector 1 2))
       (aset v 1 v)
       (message "%S" v)
       (define w (vector 'a))
       (aset w 0 (list 'b v))
       (message "%s" w))))
  (check-equal? (reverse said) '("[1 #0]" "[(b [1 #2])]"))
  (reset-registry!))

; spec: lisp/control-library#R110
(test-case "a string regexp longer than 64 KiB is refused as invalid"
  (reset-registry!)
  (define said '())
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     `((message "%S" (condition-case e (string-match ,(make-string 70000 #\a) "a")
                       (invalid-regexp "too long"))))))
  (check-equal? said '("\"too long\""))
  (reset-registry!))

; spec: lisp/control-library#R126
(test-case "a regexp's length is counted in bytes, and split-string's are checked too"
  (reset-registry!)
  (define said '())
  ;; 30,000 characters of three bytes each: 90,000 bytes, past the bound.
  (define wide (make-string 30000 (integer->char #x4e00)))
  (parameterize ([current-message-sink (lambda (text) (set! said (cons text said)))])
    (eval-control-module
     `((message "%S" (condition-case e (string-match ,wide "a")
                       (invalid-regexp "too long")))
       (message "%S" (condition-case e (split-string "a,b" ,wide)
                       (invalid-regexp "separators refused")))
       (message "%S" (condition-case e (split-string " a ,b" "," nil ,wide)
                       (invalid-regexp "trim refused")))
       (message "%S" (split-string " a ,b " "," nil " ")))))
  (check-equal? (reverse said)
                '("\"too long\""
                  "\"separators refused\""
                  "\"trim refused\""
                  "(\"a\" \"b\")"))
  (reset-registry!))

; spec: input/kmacro#R121
(test-case "keyboard macro functions run the core's commands (decision 0173)"
  (define seen '())
  (reset-registry!)
  (parameterize ([current-core-backend
                  (core-backend (lambda (name args prefix-arg buffer)
                                  (set! seen (cons (list name args prefix-arg) seen)) #f)
                                void void void)])
    (eval-control-text
     (string-append
      "(start-kbd-macro)\n"
      "(start-kbd-macro #t)\n"
      "(end-kbd-macro)\n"
      "(end-kbd-macro 3)\n"
      "(execute-kbd-macro (kbd \"C-a  hello SPC RET\"))\n"
      "(execute-kbd-macro 'my-macro 0)\n"
      "(call-last-kbd-macro 2)\n"
      "(name-last-kbd-macro 'tidy)\n"
      "(insert-kbd-macro 'tidy)\n"
      "(define-kbd-macro tidy \"C-a C-k\")\n")))
  (check-equal?
   (reverse seen)
   '(("start-kbd-macro" () #f)
     ("start-kbd-macro" (#t) #f)
     ("end-kbd-macro" () #f)
     ("end-kbd-macro" (3) #f)
     ("execute-kbd-macro" ("C-a hello SPC RET" 1) #f)
     ("execute-kbd-macro" ("my-macro" 0 #t) #f)
     ("call-last-kbd-macro" () 2)
     ("name-last-kbd-macro" ("tidy") #f)
     ("insert-kbd-macro" ("tidy") #f)
     ("define-kbd-macro" ("tidy" "C-a C-k") #f)))
  (check-exn exn:fail? (lambda () (eval-control-text "(execute-kbd-macro \"x\" -1)\n")))
  (check-exn exn:fail? (lambda () (eval-control-text "(kbd 'x)\n"))))

;; ---------------------------------------------------------------------------------------------
;; Decision 0191: string-search, plist-get, and Emacs's &optional and &rest in define-function

; spec: lisp/control-library#R144
(test-case "string-search finds a string without folding case; plist-get reads a property list"
  (check-equal? (c:string-search "ab" "xxabab") 2)
  (check-equal? (c:string-search "ab" "xxabab" 3) 4)
  (check-equal? (c:string-search "AB" "xxabab") '())
  (check-equal? (c:string-search "" "abc" 3) 3)
  (check-exn #rx"args out of range" (lambda () (c:string-search "a" "abc" 4)))
  (check-equal? (c:plist-get '(:code 0 :failed ()) ':code) 0)
  (check-equal? (c:plist-get '(:code 0 :failed ()) ':cancelled) '())
  (check-equal? (c:plist-get '(:code) ':code) '()))

; spec: lisp/control-library#R145
(test-case "define-function takes Emacs's &optional, nil when not given, and &rest"
  (check-not-exn
   (lambda ()
     (eval-control-module
      '((define-function (probe-opt a &optional b c &rest more) "Its arguments." (list a b c more))
        (unless (equal? (probe-opt 1) '(1 () () ())) (error "one: ~s" (probe-opt 1)))
        (unless (equal? (probe-opt 1 2 3 4 5) '(1 2 3 (4 5))) (error "five"))
        (define-function (probe-rest &rest xs) "Them." xs)
        (unless (equal? (probe-rest) '()) (error "none"))))))
  (check-exn #rx"&rest is followed by one name"
             (lambda () (eval-control-module '((define-function (bad &rest) "x" 1))))))
