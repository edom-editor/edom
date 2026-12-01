#lang racket/base
;; Round 1 of C-22: what used to do nothing does what the manual says, and what edom leaves
;; out is unbound with a reason (C-23).
(module+ test
  (require rackunit
           racket/file
           racket/string
           "util.rkt"
           "../main.rkt"
           "../unsupported.rkt")

  ; spec: lisp/elisp-lite#R36
  (test-case "add-hook orders by depth; a new function goes before its equals unless depth > 0"
    (el-eval-string "(defvar hon-h1 nil)")
    (el-eval-string "(add-hook 'hon-h1 'a) (add-hook 'hon-h1 'b) (add-hook 'hon-h1 'c 90)
                     (add-hook 'hon-h1 'd -50) (add-hook 'hon-h1 'e t) (add-hook 'hon-h1 'a)")
    (check-el "hon-h1" "(d b a c e)")
    (el-eval-string "(remove-hook 'hon-h1 'b)")
    (check-el "hon-h1" "(d a c e)"))

  ; spec: lisp/elisp-lite#R37, lisp/elisp-lite#R52
  (test-case "a local hook holds t, which runs the global functions there"
    (el-eval-string "(defvar hon-h2 nil) (defvar hon-log nil)")
    (check-el "(with-temp-buffer
                 (setq hon-log nil)
                 (add-hook 'hon-h2 (lambda () (push 'global hon-log)))
                 (add-hook 'hon-h2 (lambda () (push 'local hon-log)) 10 t)
                 (run-hooks 'hon-h2)
                 (list (nreverse hon-log) (length hon-h2) (length (default-value 'hon-h2))
                       (local-variable-p 'hon-h2)))"
              "((global local) 2 1 t)")
    (check-el "(with-temp-buffer (add-hook 'hon-h2 'x nil t) (remove-hook 'hon-h2 'x t)
                 (local-variable-p 'hon-h2))"
              "nil")
    (check-el "(progn (setq hon-log nil) (run-hooks 'hon-h2) hon-log)" "(global)"))

  ; spec: lisp/elisp-lite#R38
  (test-case "run-hook-with-args-until-success and -until-failure, run-hook-wrapped"
    (el-eval-string "(defvar hon-h3 nil)
                     (add-hook 'hon-h3 (lambda (x) (and (> x 1) 'big)))
                     (add-hook 'hon-h3 (lambda (_x) nil))")
    (check-el "(run-hook-with-args-until-success 'hon-h3 2)" "big")
    (check-el "(run-hook-with-args-until-failure 'hon-h3 2)" "nil")
    (check-el "(run-hook-wrapped 'hon-h3 (lambda (f x) (and (funcall f x) (list 'wrapped x))) 5)"
              "(wrapped 5)")
    ;; A hook whose value is a single function.
    (el-eval-string "(defvar hon-h4 (lambda () 'one))")
    (check-el "(run-hook-with-args-until-success 'hon-h4)" "one"))

  ; spec: lisp/elisp-lite#R35
  (test-case "with-eval-after-load runs when the feature is provided, or at once"
    (el-eval-string "(defvar hon-ran 0)
                     (with-eval-after-load 'hon-feature (setq hon-ran (1+ hon-ran)))")
    (check-el "hon-ran" "0")
    (el-eval-string "(provide 'hon-feature)")
    (check-el "hon-ran" "1")
    (el-eval-string "(eval-after-load 'hon-feature (lambda () (setq hon-ran (+ hon-ran 10))))")
    (check-el "hon-ran" "11"))

  ; spec: lisp/elisp-lite#R35
  (test-case "eval-after-load on a file name runs at the end of loading it, then after-load-functions"
    (define d (make-temporary-file "elisp-hon-~a" 'directory))
    (define f (build-path d "hon-lib.el"))
    (with-output-to-file f (lambda () (display "(defvar hon-lib-loaded t)\n(provide 'hon-lib)\n")))
    (el-eval-string "(defvar hon-order nil)
                     (eval-after-load \"hon-lib\" '(push (list 'file hon-lib-loaded) hon-order))
                     (with-eval-after-load 'hon-lib (push 'feature hon-order))
                     (add-hook 'after-load-functions (lambda (f) (push (file-name-nondirectory f) hon-order)))")
    (el-load f)
    (check-el "(nreverse hon-order)" "(feature (file t) \"hon-lib.el\")")
    (check-el (format "(and (assoc ~s load-history) t)" (path->string f)) "t")
    (el-eval-string "(setq after-load-functions nil)")
    (delete-directory/files d))

  ; spec: lisp/elisp-lite#R39, lisp/elisp-lite#R40
  (test-case "define-derived-mode: the parent's body and hook, keymap, syntax and abbrev tables"
    (el-eval-string "(defvar hon-mlog nil)
                     (define-derived-mode hon-parent-mode prog-mode \"Par\" (push 'parent-body hon-mlog))
                     (define-derived-mode hon-child-mode hon-parent-mode \"Child\"
                       \"A child.\" :after-hook (push 'after hon-mlog)
                       (push 'child-body hon-mlog))
                     (add-hook 'hon-parent-mode-hook (lambda () (push 'parent-hook hon-mlog)))
                     (add-hook 'hon-child-mode-hook (lambda () (push 'child-hook hon-mlog)))")
    (check-el "(with-temp-buffer
                 (hon-child-mode)
                 (list major-mode mode-name (nreverse hon-mlog)
                       (eq (current-local-map) hon-child-mode-map)
                       (eq (keymap-parent hon-child-mode-map) hon-parent-mode-map)
                       (eq (syntax-table) hon-child-mode-syntax-table)
                       (eq (syntax-table-parent hon-child-mode-syntax-table) hon-parent-mode-syntax-table)
                       (eq local-abbrev-table hon-child-mode-abbrev-table)
                       (equal (abbrev-table-get hon-child-mode-abbrev-table :parents)
                              (list hon-parent-mode-abbrev-table))))"
              "(hon-child-mode \"Child\" (parent-body child-body parent-hook child-hook after) t t t t t t)")
    (check-el "(with-temp-buffer (hon-child-mode)
                 (list (derived-mode-p 'prog-mode) (derived-mode-p 'text-mode 'hon-parent-mode)
                       (derived-mode-p '(text-mode)) (provided-mode-derived-p 'hon-child-mode 'prog-mode)
                       (derived-mode-all-parents 'hon-child-mode)))"
              "(prog-mode hon-parent-mode nil prog-mode (hon-child-mode hon-parent-mode prog-mode))")
    (check-el "(with-temp-buffer (hon-child-mode) (fundamental-mode) (list major-mode (current-local-map)))"
              "(fundamental-mode nil)")
    (check-el "(with-temp-buffer (list major-mode (derived-mode-p 'prog-mode)))" "(fundamental-mode nil)"))

  ; spec: lisp/elisp-lite#R41
  (test-case "define-minor-mode: ARG from Lisp, hooks, lighter, keymap, buffer-local or global"
    (el-eval-string "(defvar hon-mm-log nil)
                     (define-minor-mode hon-minor \"Doc.\" :lighter \" Hon\"
                       :keymap (list (cons (kbd \"C-c h\") 'ignore))
                       (push (list 'body hon-minor) hon-mm-log))
                     (add-hook 'hon-minor-hook (lambda () (push 'hook hon-mm-log)))
                     (add-hook 'hon-minor-on-hook (lambda () (push 'on hon-mm-log)))
                     (add-hook 'hon-minor-off-hook (lambda () (push 'off hon-mm-log)))")
    (check-el "(with-temp-buffer
                 (list (hon-minor) (hon-minor 'toggle) (hon-minor 1) (hon-minor 0) (hon-minor nil)
                       (memq 'hon-minor local-minor-modes) (local-variable-p 'hon-minor)))"
              "(t nil t nil t (hon-minor) t)")
    (check-el "(with-temp-buffer hon-minor)" "nil")
    (check-el "(length (seq-filter (lambda (x) (memq x '(on off))) hon-mm-log))" "5")
    (check-el "(list (assq 'hon-minor minor-mode-alist) (eq (cdr (assq 'hon-minor minor-mode-map-alist)) hon-minor-map)
                     (lookup-key hon-minor-map (kbd \"C-c h\")) (memq 'hon-minor minor-mode-list))"
              "((hon-minor \" Hon\") t ignore (hon-minor))")
    (el-eval-string "(define-minor-mode hon-global \"Doc.\" :global t :init-value t)")
    (check-el "(list hon-global (with-temp-buffer (hon-global -1) hon-global) hon-global
                     (custom-variable-p 'hon-global))"
              "(t nil nil t)"))

  ; spec: lisp/elisp-lite#R42
  (test-case "define-globalized-minor-mode turns the mode on in buffers and in new major modes"
    (el-eval-string "(define-minor-mode hon-local \"Doc.\")
                     (define-globalized-minor-mode hon-global-local hon-local (lambda () (hon-local 1)))")
    (check-el "(with-current-buffer (get-buffer-create \"hon-buf\") (hon-global-local 1) (prog-mode) hon-local)" "t")
    (check-el "(progn (hon-global-local -1) (with-current-buffer \"hon-buf\" hon-local))" "nil")
    (el-eval-string "(kill-buffer \"hon-buf\")"))

  ; spec: lisp/elisp-lite#R53
  (test-case "buffer modification: ticks, the flag, change hooks, read-only"
    (check-el "(with-temp-buffer
                 (insert \"abc\")
                 (list (buffer-modified-p) (progn (set-buffer-modified-p nil) (buffer-modified-p))
                       (progn (insert \"x\") (buffer-modified-p))
                       (> (buffer-modified-tick) 1)))"
              "(t nil t t)")
    (check-el "(with-temp-buffer
                 (let (log)
                   (add-hook 'before-change-functions (lambda (b e) (push (list 'before b e) log)) nil t)
                   (add-hook 'after-change-functions (lambda (b e l) (push (list 'after b e l) log)) nil t)
                   (insert \"abc\") (delete-region 1 2)
                   (nreverse log)))"
              "((before 1 1) (after 1 4 0) (before 1 2) (after 1 1 1))")
    (check-el "(with-temp-buffer (insert \"a\") (set-buffer-modified-p nil)
                 (with-silent-modifications (insert \"b\")) (list (buffer-modified-p) (buffer-string)))"
              "(nil \"ab\")")
    (check-el-error "(with-temp-buffer (setq buffer-read-only t) (insert \"x\"))" 'buffer-read-only)
    (check-el "(with-temp-buffer (setq buffer-read-only t) (let ((inhibit-read-only t)) (insert \"x\")) (buffer-string))"
              "\"x\""))

  ; spec: lisp/elisp-lite#R56
  (test-case "each buffer has its own syntax table"
    (check-el "(let ((st (make-syntax-table)))
                 (with-temp-buffer
                   (set-syntax-table st)
                   (list (eq (syntax-table) st)
                         (with-temp-buffer (eq (syntax-table) (standard-syntax-table)))
                         (eq (syntax-table) st))))"
              "(t t t)"))

  ; spec: lisp/elisp-lite#R43
  (test-case "faces and customization metadata are recorded"
    (el-eval-string "(defface hon-face '((t :weight bold)) \"A face.\")")
    (check-el "(list (facep 'hon-face) (facep 'font-lock-keyword-face) (facep 'hon-no-face)
                     (face-documentation 'hon-face))"
              "(t t nil \"A face.\")")
    (el-eval-string "(defvar hon-opt nil) (custom-add-option 'hon-opt 'x) (custom-add-option 'hon-opt 'x)")
    (check-el "(get 'hon-opt 'custom-options)" "(x)"))

  ; spec: lisp/elisp-lite#R43
  (test-case "font-lock keywords are kept; the fontifying commands are unbound"
    (check-el "(with-temp-buffer (font-lock-add-keywords nil '((\"a\" . font-lock-keyword-face)))
                 (font-lock-add-keywords nil '((\"b\" . font-lock-type-face)) 'append)
                 (mapcar #'car font-lock-keywords))"
              "(\"a\" \"b\")")
    (el-eval-string "(font-lock-add-keywords 'hon-parent-mode '((\"z\" . font-lock-warning-face)))")
    (check-el "(cdr (assq 'hon-parent-mode font-lock-keywords-alist))"
              "((((\"z\" . font-lock-warning-face))))")
    (check-el "(list (fboundp 'font-lock-ensure) (fboundp 'font-lock-mode))" "(nil nil)"))

  ; spec: lisp/elisp-lite#R30
  (test-case "byte-compile returns a function, as there is no byte code"
    (check-el "(funcall (byte-compile '(lambda (x) (* 2 x))) 4)" "8")
    (el-eval-string "(defun hon-bc (x) (1+ x))")
    (check-el "(funcall (byte-compile 'hon-bc) 1)" "2"))

  ; spec: core/text#R51, lisp/elisp-lite#R55, lisp/elisp-lite#R66, lisp/elisp-lite#R67
  ; spec: lisp/elisp-lite#R68
  (test-case "an unsupported function is unbound and its void-function message says why"
    (check-el "(fboundp 'posn-at-point)" "nil")
    (check-el "(condition-case e (posn-at-point) (void-function (car e)))" "void-function")
    (check-true (string-contains?
                 (el "(condition-case e (posn-at-point) (error (error-message-string e)))")
                 "pixel geometry"))
    (check-el "(stringp (edom-unsupported-reason 'x-display-pixel-width))" "t")
    (check-el "(edom-unsupported-reason 'car)" "nil")
    (check-el "(get 'edom-unsupported 'error-conditions)" "(edom-unsupported error)")
    (check-el "(condition-case e (narrow-to-region 1 1) (edom-unsupported (car (cdr e))))" "narrow-to-region"))

  ; spec: lisp/elisp-lite#R63
  (test-case "called-interactively-p is true in the command called interactively, not below it"
    (el-eval-string "(defun hon-ci-inner () (interactive) (called-interactively-p 'any))
                     (defun hon-ci () (interactive) (list (called-interactively-p 'any) (hon-ci-inner)))")
    (check-el "(list (hon-ci) (call-interactively 'hon-ci) (funcall-interactively 'hon-ci))"
              "((nil nil) (t nil) (t nil))"))

  (test-case "intern with an obarray of its own"
    (check-el "(let ((ob (obarray-make)))
                 (list (eq (intern \"hon-x\" ob) (intern \"hon-x\" ob))
                       (eq (intern \"hon-x\" ob) 'hon-x)
                       (intern-soft \"hon-y\" ob)
                       (let (names) (mapatoms (lambda (s) (push (symbol-name s) names)) ob) names)
                       (progn (unintern \"hon-x\" ob) (intern-soft \"hon-x\" ob))
                       (obarrayp ob) (eq (intern \"car\" obarray) 'car)))"
              "(t nil nil (\"hon-x\") nil t t)"))

  ; spec: lisp/elisp-lite#R30
  (test-case "hashes, cyclic aliases, function kinds"
    (check-el "(list (md5 \"abc\") (sha1 \"abc\") (secure-hash 'sha256 \"\"))"
              "(\"900150983cd24fb0d6963f7d28e17f72\" \"a9993e364706816aba3e25717850c26c9cd0d89d\" \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\")")
    (check-el-error "(progn (defalias 'hon-cyc-a 'hon-cyc-b) (defalias 'hon-cyc-b 'hon-cyc-a))"
                    'cyclic-function-indirection)
    (check-el "(list (interpreted-function-p (lambda (x) x)) (compiled-function-p (lambda (x) x))
                     (compiled-function-p (symbol-function 'car)) (native-comp-available-p))"
              "(t nil t nil)"))

  ; spec: lisp/elisp-lite#R20
  (test-case "a circular list is an error where the manual says so, not a hang"
    (el-eval-string "(defvar hon-c2 (list 1 2)) (setcdr (cdr hon-c2) hon-c2)")
    (check-el-error "(length hon-c2)" 'circular-list)
    (check-el-error "(memq 3 hon-c2)" 'circular-list)
    (check-el-error "(assq 'x hon-c2)" 'circular-list)
    (check-el-error "(reverse hon-c2)" 'circular-list)
    (check-el-error "(plist-put hon-c2 3 3)" 'circular-list)
    (check-el "(list (car (memq 2 hon-c2)) (plist-get hon-c2 3) (length> hon-c2 10))" "(2 nil t)"))

  ; spec: lisp/elisp-lite#R1, lisp/elisp-lite#R8, lisp/elisp-lite#R29
  (test-case "the reader's #RADIXr, setq of nil at run time, let-alist, thingatpt"
    (check-el "(list #16rFF #2r-101 #36rZ)" "(255 -5 35)")
    (check-el-error "(setq nil 1)" 'setting-constant)
    (check-el "(let-alist '((a . 1) (b . ((c . 3)))) (list .a .b.c))" "(1 3)")
    (check-el "(progn (require 'thingatpt)
                 (with-temp-buffer (insert \"foo-bar baz 42\") (goto-char 3)
                   (list (thing-at-point 'symbol) (thing-at-point 'word)
                         (progn (goto-char 14) (number-at-point)))))"
              "(\"foo-bar\" \"foo\" 42)"))

  ; spec: lisp/elisp-lite#R27, lisp/elisp-lite#R65
  (test-case "every function in the unsupported table is unbound"
    (define bound
      (for/list ([sym (in-hash-keys unsupported-functions)]
                 #:when (el-function sym))
        sym))
    (check-equal? bound '()))

  ; spec: lisp/elisp-lite#R63, lisp/elisp-lite#R102
  (test-case "called-interactively-p is nil in a plain function the command calls, as in Emacs"
    (el-eval-string "(defun hon-ci-plain () (called-interactively-p 'any))
                     (defun hon-ci2 () (interactive)
                       (list (called-interactively-p 'any) (hon-ci-plain)
                             (funcall (lambda () (called-interactively-p 'any)))
                             (when t (called-interactively-p 'any))))")
    (check-el "(list (call-interactively 'hon-ci2) (hon-ci2))" "((t nil nil t) (nil nil nil nil))"))

  ; spec: lisp/elisp-lite#R51
  (test-case "mark-active is buffer-local: each buffer's mark is active or not"
    (check-el "(let ((b1 (generate-new-buffer \"hon-m1\")) (b2 (generate-new-buffer \"hon-m2\")))
                 (with-current-buffer b1 (set-mark 1))
                 (list (buffer-local-value 'mark-active b1) (buffer-local-value 'mark-active b2)
                       (local-variable-if-set-p 'mark-active)))"
              "(t nil t)"))

  ; spec: lisp/elisp-lite#R40, lisp/elisp-lite#R97
  (test-case "derived-mode-p takes the modes as arguments or as one list"
    (check-el "(with-temp-buffer (prog-mode)
                 (list (derived-mode-p 'prog-mode) (derived-mode-p '(text-mode prog-mode))
                       (derived-mode-p 'text-mode 'prog-mode) (derived-mode-p '(text-mode))))"
              "(prog-mode prog-mode prog-mode nil)"))

  ; spec: lisp/elisp-lite#R8, lisp/elisp-lite#R98
  (test-case "a defconst variable may be set, as the manual allows; nil, t and keywords may not"
    (check-el "(progn (defconst hon-c 1) (setq hon-c 2) hon-c)" "2")
    (check-el-error "(setq t 1)" 'setting-constant)
    (check-el-error "(set :hon-k 1)" 'setting-constant))

  ; spec: lisp/elisp-lite#R6, lisp/elisp-lite#R100
  (test-case "\\N{U+X} is read; a character name is a read error"
    (check-el "(list ?\\N{U+41} \"a\\N{U+42}\")" "(65 \"aB\")")
    (check-equal? (with-handlers ([exn:fail? (lambda (e) 'error)]) (el-eval-string "?\\N{HAIR SPACE}"))
                  'error)))
