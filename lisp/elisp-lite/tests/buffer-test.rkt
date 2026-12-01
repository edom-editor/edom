#lang racket/base
(module+ test
  (require rackunit
           racket/list
           "util.rkt"
           "../main.rkt"
           "../../runtime/api.rkt")

  ;; Run Elisp source against a fresh string buffer; returns (values printed-result contents
  ;; 0-based-point).
  (define (in-buffer text point src)
    (define b (make-string-buffer text point))
    (define result (parameterize ([current-buffer-backend b]) (el src)))
    (values result (string-buffer-contents b) (parameterize ([current-buffer-backend b]) (buffer-point))))

  (define-syntax-rule (check-buffer text point src expected-result expected-text expected-point)
    (let-values ([(r t p) (in-buffer text point src)])
      (check-equal? (list r t p) (list expected-result expected-text expected-point) src)))

  (test-case "the edom- primitives reach the core's commands, buffers and elements"
    (define calls '())
    (define backend
      (core-backend
       (lambda (name args prefix-arg buffer)
         (set! calls (cons (list name args prefix-arg buffer) calls))
         (equal? name "switch-to-buffer"))
       (lambda (name text show?)
         (set! calls (cons (list 'create name text show?) calls))
         (cons 9 name))
       (lambda () 1)
       (lambda (id) (void))))
    (define tree
      (tree-backend
       (lambda (get)
         (case (car get)
           [(buffers) '((1 "*scratch*") (9 "out"))]
           [(elements)
            (set! calls (cons get calls))
            '(((12 "h2" "heading" 6 (("id" "x"))) (15 "div" () () ())) ())]
           [else (error "unexpected query" get)]))
       void
       (lambda (parent index content) 0)
       1
       1))
    (define (el/core src)
      (parameterize ([current-core-backend backend]
                     [current-tree-backend tree]
                     [current-buffer-backend (make-string-buffer "")])
        (el src)))
    ;; A command is named by a symbol or a string; t and nil cross as true and the empty list.
    (check-equal? (el/core "(edom-run-command 'next-buffer)") "nil")
    (check-equal? (el/core "(edom-run-command \"web-click\" 14 \"s\" t nil '(1 2))") "nil")
    (check-equal? (el/core "(edom-run-command 'switch-to-buffer)") "t")
    (check-equal? (reverse calls)
                  '(("next-buffer" () #f #f)
                    ("web-click" (14 "s" #t () (1 2)) #f #f)
                    ("switch-to-buffer" () #f #f)))
    (set! calls '())
    ;; Keyboard macros through the core's commands (spec/input/kmacro.md R121).
    (el/core "(execute-kbd-macro (kbd \"C-a x\") 3)")
    (el/core "(execute-kbd-macro \"ab\")")
    (el/core "(start-kbd-macro) (end-kbd-macro 2) (call-last-kbd-macro)")
    (check-equal? (reverse calls)
                  '(("execute-kbd-macro" ("C-a x" 3) #f #f)
                    ("execute-kbd-macro" ("a b" 1) #f #f)
                    ("start-kbd-macro" () #f #f)
                    ("end-kbd-macro" (2) #f #f)
                    ("call-last-kbd-macro" () 1 #f)))
    (set! calls '())
    (check-equal? (el/core "(edom-create-buffer \"out\")") "9")
    (check-equal? (el/core "(edom-create-buffer \"out\" \"text\" t)") "9")
    (check-equal? (el/core "(edom-buffer-list)") "((1 . \"*scratch*\") (9 . \"out\"))")
    (check-equal? (el/core "(cdr (assq 9 (edom-buffer-list)))") "\"out\"")
    (check-equal? (el/core "(edom-switch-to-buffer \"out\")") "nil")
    (check-equal? (el/core "(edom-kill-buffer 9)") "nil")
    (check-equal? (reverse calls)
                  '((create "out" "" #f)
                    (create "out" "text" #t)
                    ("switch-to-buffer" (9) #f #f)
                    ("kill-buffer" ("out") #f #f)))
    (set! calls '())
    ;; Positions are 1-based on the Elisp side.
    (check-equal? (el/core "(edom-elements-by-role 'heading 'id)")
                  "((12 \"h2\" \"heading\" 7 (\"id\" . \"x\")) (15 \"div\" nil nil))")
    (check-equal? (el/core "(mapcar #'car (edom-elements-by-tag \"h2\"))") "(12 15)")
    (check-equal? (map caddr (reverse calls)) '((role "heading") (tag "h2")))
    (check-el-error "(edom-run-command 7)" 'wrong-type-argument)
    (check-el-error "(edom-create-buffer 'name)" 'wrong-type-argument))

  ; spec: lisp/elisp-lite#R44
  (test-case "positions are 1-based in Elisp and 0-based in api.rkt"
    (check-buffer "hello" 0 "(point)" "1" "hello" 0)
    (check-buffer "hello" 5 "(list (point) (point-min) (point-max))" "(6 1 6)" "hello" 5)
    (check-buffer "hello" 0 "(goto-char 3)" "3" "hello" 2)
    (check-buffer "hello" 0 "(progn (goto-char 100) (point))" "6" "hello" 5)
    (check-buffer "hello" 2 "(list (bobp) (eobp))" "(nil nil)" "hello" 2)
    (check-buffer "hello" 0 "(list (bobp) (eobp))" "(t nil)" "hello" 0)
    (check-buffer "hello" 5 "(list (bobp) (eobp))" "(nil t)" "hello" 5))

  ; spec: lisp/elisp-lite#R44
  (test-case "motion"
    (check-buffer "hello" 0 "(progn (forward-char 2) (point))" "3" "hello" 2)
    (check-buffer "hello" 3 "(progn (backward-char) (point))" "3" "hello" 2)
    (check-buffer "ab cd  ef" 0 "(progn (forward-word) (point))" "3" "ab cd  ef" 2)
    (check-buffer "ab cd  ef" 2 "(progn (forward-word 2) (point))" "10" "ab cd  ef" 9)
    (check-buffer "ab cd  ef" 9 "(progn (backward-word) (point))" "8" "ab cd  ef" 7)
    (check-buffer "ab\ncd\nef" 4 "(list (line-beginning-position) (line-end-position))" "(4 6)" "ab\ncd\nef" 4)
    (check-buffer "ab\ncd\nef" 4 "(progn (beginning-of-line) (point))" "4" "ab\ncd\nef" 3)
    (check-buffer "ab\ncd\nef" 4 "(progn (end-of-line) (point))" "6" "ab\ncd\nef" 5)
    (check-buffer "ab\ncd\nef" 0 "(list (forward-line 1) (point))" "(0 4)" "ab\ncd\nef" 3)
    (check-buffer "ab\ncd\nef" 7 "(list (forward-line -1) (point))" "(0 4)" "ab\ncd\nef" 3)
    (check-buffer "abc  de" 0 "(list (skip-chars-forward \"a-c\") (point))" "(3 4)" "abc  de" 3)
    (check-buffer "abc  de" 5 "(list (skip-chars-backward \" \") (point))" "(-2 4)" "abc  de" 3)
    (let-values ([(r t p) (in-buffer "ab" 2 "(condition-case e (forward-char) (end-of-buffer 'eob))")])
      (check-equal? r "eob"))
    (let-values ([(r t p) (in-buffer "ab" 0 "(condition-case e (backward-char) (beginning-of-buffer 'bob))")])
      (check-equal? r "bob")))

  ; spec: lisp/elisp-lite#R44
  (test-case "reading text"
    (check-buffer "hello" 1 "(list (char-after) (char-before) (char-after 1) (char-before 1) (char-after 6))"
                  "(101 104 104 nil nil)" "hello" 1)
    (check-buffer "hello" 0 "(buffer-substring 2 4)" "\"el\"" "hello" 0)
    (check-buffer "hello" 0 "(buffer-substring 4 2)" "\"el\"" "hello" 0)
    (check-buffer "hello" 0 "(buffer-substring-no-properties 1 6)" "\"hello\"" "hello" 0)
    (check-buffer "hello" 0 "(buffer-string)" "\"hello\"" "hello" 0)
    (let-values ([(r t p) (in-buffer "ab" 0 "(condition-case e (buffer-substring 1 9) (args-out-of-range 'range))")])
      (check-equal? r "range")))

  ; spec: lisp/elisp-lite#R47
  (test-case "editing"
    (check-buffer "hello" 5 "(insert \" world\")" "nil" "hello world" 11)
    (check-buffer "hello" 0 "(insert \"a\" ?b \"c\")" "nil" "abchello" 3)
    (check-buffer "hello" 2 "(insert \"XY\")" "nil" "heXYllo" 4)
    (check-buffer "hello" 5 "(delete-region 2 4)" "nil" "hlo" 3)
    (check-buffer "hello" 5 "(delete-region 4 2)" "nil" "hlo" 3)
    (check-buffer "hello" 1 "(delete-char 2)" "nil" "hlo" 1)
    (check-buffer "hello" 3 "(delete-char -2)" "nil" "hlo" 1)
    (check-buffer "hello" 0 "(erase-buffer)" "nil" "" 0)
    (check-buffer "hello" 0 "(progn (goto-char (point-max)) (insert \"!\") (goto-char (point-min)) (insert \">\") (buffer-string))"
                  "\">hello!\"" ">hello!" 1)
    (check-buffer "hello world" 0 "(upcase-region 1 6)" "nil" "HELLO world" 0)
    (check-buffer "hello world" 0 "(upcase-word 1)" "nil" "HELLO world" 5))

  ; spec: lisp/elisp-lite#R50
  (test-case "save-excursion restores point and follows edits"
    (check-buffer "hello" 2 "(save-excursion (goto-char 5) (point))" "5" "hello" 2)
    (check-buffer "hello" 2 "(save-excursion (goto-char 1) (insert \"ab\"))" "nil" "abhello" 4)
    (check-buffer "hello" 4 "(save-excursion (delete-region 1 3))" "nil" "llo" 2)
    (check-buffer "hello" 2 "(ignore-errors (save-excursion (goto-char 5) (error \"x\")))" "nil" "hello" 2))

  ; spec: lisp/elisp-lite#R49
  (test-case "searching"
    (check-buffer "foo bar foo" 0 "(list (re-search-forward \"o+\") (match-beginning 0) (match-string 0))"
                  "(4 2 \"oo\")" "foo bar foo" 3)
    (check-buffer "foo bar foo" 0 "(re-search-forward \"zzz\" nil t)" "nil" "foo bar foo" 0)
    (check-buffer "foo bar foo" 0 "(condition-case nil (re-search-forward \"zzz\") (search-failed 'failed))"
                  "failed" "foo bar foo" 0)
    (check-buffer "foo bar foo" 0 "(search-forward \"bar\")" "8" "foo bar foo" 7)
    (check-buffer "foo bar foo" 11 "(search-backward \"foo\")" "9" "foo bar foo" 8)
    (check-buffer "foo bar foo" 11 "(re-search-backward \"b\\\\(a\\\\)\")" "5" "foo bar foo" 4)
    (check-buffer "foo bar" 4 "(list (looking-at \"b\\\\(a\\\\)\") (match-end 1))" "(t 7)" "foo bar" 4)
    (check-buffer "foo bar" 0 "(looking-at \"bar\")" "nil" "foo bar" 0)
    (check-buffer "a1b22c" 0 "(let (acc) (while (re-search-forward \"[0-9]+\" nil t) (push (match-string 0) acc)) acc)"
                  "(\"22\" \"1\")" "a1b22c" 5)
    (check-buffer "a-b-c" 0 "(progn (while (search-forward \"-\" nil t) (replace-match \"+\" t t)) (buffer-string))"
                  "\"a+b+c\"" "a+b+c" 4)
    (check-buffer "aba" 0 "(count-matches \"a\" 1 4)" "2" "aba" 0))

  ; spec: lisp/elisp-lite#R46, lisp/elisp-lite#R54
  (test-case "with-temp-buffer"
    (check-el "(with-temp-buffer (insert \"abc\") (goto-char 2) (insert \"X\") (buffer-string))" "\"aXbc\"")
    (check-el "(with-temp-buffer (insert \"one two\") (goto-char (point-min)) (forward-word) (buffer-substring (point-min) (point)))"
              "\"one\"")
    (check-el "(with-temp-buffer (insert (propertize \"ab\" 'face 'bold) \"c\") (list (get-text-property 0 'face (buffer-string)) (get-text-property 2 'face (buffer-string))))"
              "(bold nil)")
    (check-el "(with-temp-buffer (insert \"aaa bbb ccc\") (let ((fill-column 7)) (fill-region (point-min) (point-max))) (buffer-string))"
              "\"aaa bbb\nccc\"")
    ;; The outer buffer is untouched.
    (check-buffer "outer" 0 "(with-temp-buffer (insert \"inner\") (buffer-string))" "\"inner\"" "outer" 0))

  ; spec: lisp/elisp-lite#R45
  (test-case "with no buffer of edom's, the current buffer is *scratch*"
    (check-equal? (el "(list (buffer-name) (point) (eq (current-buffer) (get-buffer \"*scratch*\")))")
                  "(\"*scratch*\" 1 t)"))

  ; spec: lisp/elisp-lite#R13, lisp/elisp-lite#R59
  (test-case "interactive defuns register commands"
    (el-load-string
     "\n\n(defun t-cmd-upcase ()\n  \"Upcase the buffer.\"\n  (interactive)\n  (upcase-region (point-min) (point-max)))\n
(defun t-cmd-pure () \"Report point.\" (declare (edom-effect pure)) (interactive) (point))
(defun t-cmd-prefix (n) (interactive \"p\") (insert (make-string n ?x)))
(defun t-not-a-command () 1)"
     #:file "/tmp/t-commands.el")
    (define c (lookup-command "t-cmd-upcase"))
    (check-true (command? c))
    (check-equal? (command-effect c) 'reversible)
    (check-equal? (command-doc c) "Upcase the buffer.")
    (check-equal? (command-source-file c) "/tmp/t-commands.el")
    (check-equal? (command-source-line c) 3)
    (define b (make-string-buffer "abc"))
    (parameterize ([current-buffer-backend b]) ((command-proc c)))
    (check-equal? (string-buffer-contents b) "ABC")
    (check-equal? (command-effect (lookup-command "t-cmd-pure")) 'pure)
    (check-equal? (command-source-line (lookup-command "t-cmd-pure")) 8)
    (define b2 (make-string-buffer ""))
    (parameterize ([current-buffer-backend b2]) ((command-proc (lookup-command "t-cmd-prefix"))))
    (check-equal? (string-buffer-contents b2) "x")
    ;; Explicit arguments bypass the interactive form; current-prefix-arg feeds "p".
    (parameterize ([current-buffer-backend b2]) ((command-proc (lookup-command "t-cmd-prefix")) 2))
    (check-equal? (string-buffer-contents b2) "xxx")
    (parameterize ([current-buffer-backend b2])
      (el-eval-string "(let ((current-prefix-arg 3)) (call-interactively 't-cmd-prefix))"))
    (check-equal? (string-buffer-contents b2) "xxxxxx")
    (check-false (lookup-command "t-not-a-command"))
    (check-el "(commandp 't-cmd-upcase)" "t")
    (check-el "(commandp 't-not-a-command)" "nil")
    ;; Redefinition is picked up by the registered thunk.
    (el-eval-string "(defun t-cmd-upcase () (interactive) (insert \"redefined\"))")
    (define b3 (make-string-buffer ""))
    (parameterize ([current-buffer-backend b3]) ((command-proc c)))
    (check-equal? (string-buffer-contents b3) "redefined")
    (check-el-error "(defun t-bad-effect () (declare (edom-effect bogus)) (interactive) 1)" 'error))

  ; spec: lisp/elisp-lite#R60, lisp/elisp-lite#R61
  (test-case "commands take the prefix argument and args from the invoke context"
    (el-load-string
     "(defun t-ctx-p (n) (interactive \"p\") (insert (format \"%S\" n)))
(defun t-ctx-raw (arg) (interactive \"P\") (insert (format \"%S\" arg)))
(defun t-ctx-var ()
  (interactive)
  (insert (format \"%S %S\" current-prefix-arg (prefix-numeric-value current-prefix-arg))))
(defun t-ctx-args (&optional a b) (interactive) (insert (format \"%S %S\" a b)))"
     #:file "/tmp/t-context.el")
    (define (run name [prefix 'none] [args '()])
      (define b (make-string-buffer ""))
      (define (go) (parameterize ([current-buffer-backend b]) ((command-proc (lookup-command name)))))
      (if (eq? prefix 'none)
          (go)
          (parameterize ([current-invoke-context (invoke-context prefix args)]) (go)))
      (string-buffer-contents b))
    ;; "p": the numeric value, 1 without a prefix argument.
    (check-equal? (run "t-ctx-p") "1")
    (check-equal? (run "t-ctx-p" #f) "1")
    (check-equal? (run "t-ctx-p" 3) "3")
    (check-equal? (run "t-ctx-p" -2) "-2")
    (check-equal? (run "t-ctx-p" 0) "0")
    ;; "P": the raw value, an integer or nil.
    (check-equal? (run "t-ctx-raw") "nil")
    (check-equal? (run "t-ctx-raw" #f) "nil")
    (check-equal? (run "t-ctx-raw" 4) "4")
    ;; The variable itself, for the extent of the command only.
    (check-equal? (run "t-ctx-var") "nil 1")
    (check-equal? (run "t-ctx-var" 7) "7 7")
    (check-el "current-prefix-arg" "nil")
    ;; Inside an invoke the context wins over a value bound by Elisp; outside it does not.
    (define b (make-string-buffer ""))
    (parameterize ([current-buffer-backend b])
      (el-eval-string "(let ((current-prefix-arg 9)) (call-interactively 't-ctx-p))")
      (parameterize ([current-invoke-context (invoke-context 2 '())])
        (el-eval-string "(let ((current-prefix-arg 9)) (call-interactively 't-ctx-p))")))
    (check-equal? (string-buffer-contents b) "99")
    ;; The invoke's args are the function's arguments, as Elisp values.
    (check-equal? (run "t-ctx-args" #f '()) "nil nil")
    (check-equal? (run "t-ctx-args" #f '("two" 3)) "\"two\" 3")
    (check-equal? (run "t-ctx-args" 5 '(#t (#f "x" 1))) "t (nil \"x\" 1)")
    (check-equal? (run "t-ctx-p" 5 '(8)) "8"))

  ; spec: lisp/elisp-lite#R62
  (test-case "prefix-numeric-value"
    (check-el "(prefix-numeric-value nil)" "1")
    (check-el "(prefix-numeric-value 5)" "5")
    (check-el "(prefix-numeric-value -3)" "-3")
    (check-el "(prefix-numeric-value '-)" "-1")
    (check-el "(prefix-numeric-value '(4))" "4")
    (check-el "(prefix-numeric-value '(16))" "16")
    (check-el-error "(prefix-numeric-value \"x\")" 'wrong-type-argument))

  ; spec: lisp/elisp-lite#R64
  (test-case "key bindings go to bind-key! on the global layer"
    (define (bound-key src)
      (el-eval-string src)
      (last (recorded-bindings)))
    (check-equal? (bound-key "(global-set-key (kbd \"C-c u\") 't-cmd-upcase)") '("global" "C-c u" "t-cmd-upcase"))
    (check-equal? (bound-key "(keymap-global-set \"M-x\" 't-cmd-upcase)") '("global" "M-x" "t-cmd-upcase"))
    (check-equal? (bound-key "(define-key global-map (kbd \"C-x C-s\") #'t-cmd-upcase)")
                  '("global" "C-x C-s" "t-cmd-upcase"))
    (check-equal? (bound-key "(define-key (current-global-map) [?\\C-c ?k] 't-cmd-upcase)")
                  '("global" "C-c k" "t-cmd-upcase"))
    (check-equal? (bound-key "(global-set-key \"\\C-cz\" 't-cmd-upcase)") '("global" "C-c z" "t-cmd-upcase"))
    (check-equal? (bound-key "(global-set-key [(control ?c) (meta ?q)] 't-cmd-upcase)")
                  '("global" "C-c M-q" "t-cmd-upcase")))

  ; spec: lisp/elisp-lite#R64
  (test-case "key descriptions convert to protocol syntax"
    (define (k desc) (key->protocol (el-eval-string (format "(kbd ~s)" desc))))
    (check-equal? (k "C-c s") "C-c s")
    (check-equal? (k "M-x") "M-x")
    (check-equal? (k "C-M-x") "C-M-x")
    (check-equal? (k "M-C-x") "C-M-x")
    (check-equal? (k "C-/") "C-/")
    (check-equal? (k "RET") "RET")
    (check-equal? (k "<return>") "RET")
    (check-equal? (k "TAB") "TAB")
    (check-equal? (k "SPC") "SPC")
    (check-equal? (k "ESC") "ESC")
    (check-equal? (k "DEL") "DEL")
    (check-equal? (k "<backspace>") "DEL")
    (check-equal? (k "<f5>") "<f5>")
    (check-equal? (k "C-<left>") "C-<left>")
    (check-equal? (k "<C-left>") "C-<left>")
    (check-equal? (k "S-<left>") "S-<left>")
    (check-equal? (k "s-z") "s-z")
    (check-equal? (k "C-S-a") "C-A")
    (check-equal? (k "A") "A")
    (check-equal? (k "C-x 4 f") "C-x 4 f")
    (check-equal? (k "<deletechar>") "<delete>")
    (check-equal? (k "C-M-s-<next>") "C-M-s-<next>")
    (check-el-error "(global-set-key (kbd \"H-a\") 't-cmd-upcase)" 'error)))
