#lang racket/base
;; The features added to raise the coverage corpus's pass rates (decisions 0105 to 0110),
;; each checked here without third_party/.
(module+ test
  (require rackunit
           racket/file
           "util.rkt"
           "../main.rkt"
           "../read.rkt"
           "../ert.rkt")

  ; spec: lisp/elisp-lite#R26
  (test-case "records and cl-defstruct"
    (el-eval-string "(cl-defstruct cov-person name (age 0) (id nil :read-only t))")
    (check-el "(make-cov-person :name \"a\" :age 3)" "#s(cov-person \"a\" 3 nil)")
    (check-el "(type-of (make-cov-person))" "cov-person")
    (check-el "(let ((p (make-cov-person :age 1))) (setf (cov-person-age p) 5) (cov-person-age p))" "5")
    (check-el "(cl-typep (make-cov-person) 'cov-person)" "t")
    (check-el "(recordp (make-cov-person))" "t")
    (check-el "(vectorp (make-cov-person))" "nil")
    (check-el "(equal (make-cov-person :name \"x\") (make-cov-person :name \"x\"))" "t")
    (check-el-error "(cov-person-age 3)" 'wrong-type-argument)
    (check-el-error "(let ((p (make-cov-person))) (setf (cov-person-id p) 1))" 'error)
    (check-el-error "(make-cov-person :nope 1)" 'error)
    (el-eval-string "(cl-defstruct (cov-student (:include cov-person) (:constructor cov-new (name &optional school))) school)")
    (check-el "(cov-new \"b\" \"u\")" "#s(cov-student \"b\" 0 nil \"u\")")
    (check-el "(cov-person-p (cov-new \"b\"))" "t")
    (check-el "(pcase (make-cov-person :name \"n\" :age 2) ((cl-struct cov-person name age) (list name age)))"
              "(\"n\" 2)")
    (check-el "(cl-struct-slot-value 'cov-person 'age (make-cov-person :age 7))" "7")
    (el-eval-string "(cl-defstruct (cov-pt (:type list) :named) x y)")
    (check-el "(make-cov-pt :x 1 :y 2)" "(cov-pt 1 2)")
    (check-el "(record 'foo 1 2)" "#s(foo 1 2)")
    (check-el "(aref (record 'foo 1) 1)" "1")
    (check-el "(type-of (car (read-from-string \"#s(bar 1)\")))" "bar"))

  ; spec: lisp/elisp-lite#R1, lisp/elisp-lite#R5
  (test-case "the reader: #N= labels, meta characters in strings, shorthands"
    (check-el "(let ((x '#1=(a b #1#))) (eq x (nth 2 x)))" "t")
    (check-el "(aref \"\\M-a\" 0)" "225")
    (check-equal? (file-shorthands
                   (string-append "(foo)\n;; Local Variables:\n;; read-symbol-shorthands: ((\"x-\" . \"long-\"))\n;; End:\n"))
                  '(("x-" . "long-")))
    (check-equal? (parameterize ([current-shorthands '(("x-" . "long-"))])
                    (let-values ([(v _) (el-read-from-string "(x-foo y-bar \\x-baz)")]) v))
                  '(long-foo y-bar x-baz)))

  ; spec: lisp/elisp-lite#R24
  (test-case "pcase-defmacro and the seq and map patterns"
    (el-eval-string "(pcase-defmacro cov-pair (a b) `(and (pred consp) (app car ,a) (app cdr ,b)))")
    (check-el "(pcase '(1 . 2) ((cov-pair x y) (+ x y)))" "3")
    (check-el "(pcase [1 2 3] ((seq a _ c) (list a c)))" "(1 3)")
    (check-el "(seq-let (a (b c)) '(1 (2 3)) (list a b c))" "(1 2 3)")
    (check-el "(progn (require 'map) (pcase '(:x 1 :y 2) ((map :x (:y yy)) (list x yy))))" "(1 2)"))

  ; spec: lisp/elisp-lite#R25
  (test-case "seq.el"
    (check-el "(seq-group-by #'cl-oddp '(1 2 3 4))" "((t 1 3) (nil 2 4))")
    (check-el "(seq-mapn #'+ '(1 2 3) [10 20])" "(11 22)")
    (check-el "(seq-positions '(1 5 2 7) 4 #'>)" "(1 3)")
    (check-el "(seq-partition [1 2 3 4 5] 2)" "([1 2] [3 4] [5])")
    (check-el "(seq-union '(1 2) '(2 3))" "(1 2 3)")
    (check-el "(seq-difference '(1 2 3) '(2))" "(1 3)")
    (check-el "(let ((v (vector 1 2))) (setf (seq-elt v 0) 9) v)" "[9 2]")
    (check-el "(let ((l '(1 2))) (eq l (seq-into l 'list)))" "t"))

  ; spec: lisp/elisp-lite#R25
  (test-case "map.el"
    (el-eval-string "(require 'map)")
    (check-el "(map-elt '((a . 1)) 'a)" "1")
    (check-el "(let ((m (list (cons 'a 1)))) (setf (map-elt m 'b) 2) m)" "((b . 2) (a . 1))")
    (check-el "(let ((m (list :a 1))) (map-put! m :b 2) m)" "(:a 1 :b 2)")
    (check-el "(map-keys [5 6])" "(0 1)")
    (check-el "(map-merge 'list '((a . 1)) '((a . 2) (b . 3)))" "((a . 2) (b . 3))")
    (check-el "(hash-table-count (map-into '((a . 1) (b . 2)) 'hash-table))" "2")
    (check-el-error "(map-into [1] 'string)" 'cl-no-applicable-method))

  ; spec: lisp/elisp-lite#R23
  (test-case "cl-seq keywords"
    (check-el "(cl-remove 'x '(1 2 3 4) :if #'cl-evenp)" "(1 3)")
    (check-el "(cl-position 2 '(2 1 2 3) :start 1)" "2")
    (check-el "(cl-count 2 '(2 1 2 3) :start 1)" "1")
    (check-el "(cl-remove-duplicates '(1 2 1 2) :start 2)" "(1 2 1 2)")
    (check-el "(cl-substitute 0 1 '(1 2 1))" "(0 2 0)")
    (check-el "(cl-mismatch '(1 2 3) '(1 2 4))" "2")
    (check-el "(cl-search '(2 3) '(1 2 3))" "1")
    (check-el "(cl-union '(a b) '(b c))" "(c a b)")
    (check-el "(cl-parse-integer \" -12 \")" "-12")
    (check-el "(cl-parse-integer \"ff\" :radix 16)" "255")
    (check-el-error "(cl-digit-char-p ?a 40)" 'args-out-of-range)
    (check-el "(progn (cl-deftype cov-small (&optional n) `(integer 0 ,(if (eq n '*) 9 n))) (list (cl-typep 3 'cov-small) (cl-typep 30 '(cov-small 20))))"
              "(t nil)")
    (check-el "(cl-symbol-macrolet ((x (car c))) (let ((c (list 1))) (setq x 5) c))" "(5)")
    (check-el "(cl-with-gensyms (a) (symbolp a))" "t"))

  ; spec: lisp/elisp-lite#R28
  (test-case "advice"
    (el-eval-string "(defun cov-add1 (x) (1+ x))")
    (el-eval-string "(advice-add 'cov-add1 :around (lambda (f x) (* 10 (funcall f x))) '((name . times10)))")
    (check-el "(cov-add1 1)" "20")
    (el-eval-string "(define-advice cov-add1 (:filter-return (r) neg) (- r))")
    (check-el "(cov-add1 1)" "-20")
    (check-el "(advice-member-p 'times10 'cov-add1)" "t")
    (el-eval-string "(advice-remove 'cov-add1 'times10)")
    (el-eval-string "(advice-remove 'cov-add1 'cov-add1@neg)")
    (check-el "(cov-add1 1)" "2")
    (check-el "(let ((f #'1+)) (add-function :filter-return (var f) #'number-to-string) (funcall f 1))" "\"2\""))

  ; spec: lisp/elisp-lite#R29
  (test-case "named-let, static-if, while-let, with-memoization, if-let*"
    (check-el "(named-let loop ((i 0)) (if (= i 100000) i (loop (1+ i))))" "100000")
    (check-el "(let (fs) (named-let l ((r '(1 2))) (when r (push (lambda () r) fs) (l (cdr r)))) (mapcar #'funcall fs))"
              "((2) (1 2))")
    (check-el "(static-if t 1 2)" "1")
    (check-el "(let ((l '(1 2)) (s 0)) (while-let ((x (pop l))) (setq s (+ s x))) s)" "3")
    (check-el "(let ((c (cons nil nil)) (n 0)) (with-memoization (car c) (setq n (1+ n))) (with-memoization (car c) (setq n (1+ n))) n)" "1")
    (check-el "(macroexpand '(if-let* ((a 1)) a))" "(let* ((a (and t 1))) (if a a))")
    (check-el-error "(macroexpand '(if-let* ((a 1 2)) a))" 'error)
    (check-el-error "(let ((nil 1)) nil)" 'setting-constant))

  ; spec: lisp/elisp-lite#R15
  (test-case "a macro whose expansion fails signals when it runs"
    (el-eval-string "(defmacro cov-bad () (error \"bad expansion\"))")
    (check-el "(progn (defun cov-uses-bad () (cov-bad)) 'defined)" "defined")
    (check-el-error "(cov-uses-bad)" 'error))

  (test-case "keymaps"
    (check-el "(let ((m (make-sparse-keymap))) (define-key m \"\\C-x\\C-f\" 'ff) (define-key m \"a\" 'aa) m)"
              "(keymap (97 . aa) (24 keymap (6 . ff)))")
    (check-el "(let ((m (make-sparse-keymap))) (define-key m (kbd \"M-x\") 'mx) m)" "(keymap (27 keymap (120 . mx)))")
    (check-el "(let ((m (define-keymap \"C-c a\" #'ignore))) (keymap-lookup m \"C-c a\"))" "ignore")
    (check-el "(let ((m (make-sparse-keymap))) (define-key m \"a\" 'x) (lookup-key m \"ab\"))" "1")
    (check-el "(let ((p (make-sparse-keymap)) (m (make-sparse-keymap))) (define-key p \"b\" 'pb) (set-keymap-parent m p) (lookup-key m \"b\"))" "pb")
    (check-el "(key-valid-p \"C-x <f1>\")" "t")
    (check-el "(key-valid-p \"<C-f1>\")" "nil")
    (check-el "(key-parse \"M-<DEL>\")" "[134217855]"))

  (test-case "time"
    (check-el "(format-time-string \"%Y-%m-%d %H:%M:%S %a %b %j %Z\" 0 t)" "\"1970-01-01 00:00:00 Thu Jan 001 UTC\"")
    (check-el "(format-time-string \"%F %T %z\" 1700000000 -18000)" "\"2023-11-14 17:13:20 -0500\"")
    (check-el "(format-time-string \"%-d %_m %3N %:z\" '(0 . 1) 3600)" "\"1  1 000 +01:00\"")
    (check-el "(decode-time 1700000000 t)" "(20 13 22 14 11 2023 2 nil 0)")
    (check-el "(encode-time '(20 13 22 14 11 2023 nil nil t))" "(25939 61696 0 0)")
    (check-el "(time-convert (encode-time '(0 0 0 1 13 2023 nil nil t)) 'integer)" "1704067200")
    (check-el "(format-time-string \"%T %Z\" 1625426636 \"CST6CDT,M3.2.0,M11.1.0\")" "\"14:23:56 CDT\"")
    (check-el "(format-time-string \"%T %Z\" 1700000000 \"CST6CDT,M3.2.0,M11.1.0\")" "\"16:13:20 CST\"")
    (check-el "(parse-time-string \"sat 8 dec 2018 12:12:12\")" "(12 12 12 8 12 2018 6 -1 nil)")
    (check-el "(parse-time-string \"2018-12-08T10:00:00Z\")" "(0 0 10 8 12 2018 nil nil 0)")
    (check-el "(time-less-p 1 '(0 2))" "t")
    (check-el "(decoded-time-add (make-decoded-time :year 2020 :month 1 :day 31 :second 0 :minute 0 :hour 0 :zone 0) (make-decoded-time :month 1))"
              "(0 0 0 29 2 2020 nil -1 0)")
    (when (file-exists? "/usr/share/zoneinfo/America/Chicago")
      (check-el "(format-time-string \"%T %Z\" 1625426636 \"America/Chicago\")" "\"14:23:56 CDT\"")
      ;; Under a guard that refuses every file, as a guarded package's may, a zone not yet
      ;; read still means the same zone (decision 0120).
      (parameterize ([current-security-guard
                      (make-security-guard (current-security-guard)
                                           (lambda (who path modes)
                                             (when path (error who "refused: ~a" path)))
                                           void)])
        (check-el "(format-time-string \"%T %Z\" 1625426636 \"America/Denver\")" "\"13:23:56 MDT\""))))

  (test-case "file names and strings"
    (check-el "(file-name-concat \"a/\" \"b\" nil \"\" \"c\")" "\"a/b/c\"")
    (check-el "(file-name-split \"/a/b/\")" "(\"\" \"a\" \"b\" \"\")")
    (check-el "(file-name-with-extension \"a.txt\" \".md\")" "\"a.md\"")
    (check-el "(file-name-parent-directory \"foo\")" "\"./\"")
    (check-el "(file-size-human-readable 1048576)" "\"1M\"")
    (check-el "(file-modes-number-to-symbolic #o755 ?d)" "\"drwxr-xr-x\"")
    (check-el "(string-width \"aあ\")" "3")
    (check-el "(string-lines \"a\\nb\\n\")" "(\"a\" \"b\")")
    (check-el "(string-limit \"hello\" 2 t)" "\"lo\"")
    (check-el "(string-fill \"aa bb cc\" 5)" "\"aa bb\ncc\"")
    (check-el "(regexp-opt '(\"a\" \"b\"))" "\"[ab]\"")
    (check-el "(xor 'a nil)" "a")
    (check-el "(let ((r (make-ring 2))) (ring-insert r 1) (ring-insert r 2) (ring-insert r 3) (ring-elements r))" "(3 2)")
    (check-el "(progn (setenv \"COV_X\" \"1\") (getenv \"COV_X\"))" "\"1\""))

  (test-case "plists, alists, symbols"
    (check-el "(let ((p (list :a 1))) (setf (plist-get p :b) 2) p)" "(:b 2 :a 1)")
    (check-el "(let ((l (list (cons 'a 1) (cons 'b 2)))) (eq l (assq-delete-all 'b l)))" "t")
    (check-el "(assoc 3 '((10) (1)) #'<)" "(1)")
    (check-el "(progn (setplist 'cov-sym nil) (put 'cov-sym 'a 1) (put 'cov-sym 'b 2) (symbol-plist 'cov-sym))" "(a 1 b 2)")
    (check-el "(intern-soft \"cov-never-read-anywhere-before\")" "nil")
    (check-el "(fixnump most-negative-fixnum)" "t"))

  (test-case "completion tables (orderless's prerequisites)"
    (check-el "(all-completions \"fo\" '(\"foo\" \"bar\" (\"fob\" . 1)))" "(\"foo\" \"fob\")")
    (check-el "(try-completion \"fo\" '(\"foo\" \"fob\"))" "\"fo\"")
    (check-el "(try-completion \"foo\" '(\"foo\"))" "t")
    (check-el "(test-completion \"foo\" '(\"foo\"))" "t")
    (check-el "(funcall (completion-table-dynamic (lambda (s) (list (concat s \"1\")))) \"a\" nil t)" "(\"a1\")"))

  (test-case "ERT: expected failures and expensive tests"
    (ert-clear-tests!)
    (el-eval-string "(ert-deftest cov-expected-fail () :expected-result :failed (should nil))")
    (el-eval-string "(ert-deftest cov-expensive () :tags '(:expensive-test) (should t))")
    (define results (run-ert-tests))
    (check-equal? (map (lambda (r) (cons (ert-result-name r) (ert-result-status r))) results)
                  '((cov-expected-fail . pass) (cov-expensive . skip)))
    (ert-clear-tests!)
    (el-eval-string "(require 'ert-x)")
    (check-el "(let (name) (ert-with-temp-directory d (setq name d) (file-directory-p d)))" "t")))
