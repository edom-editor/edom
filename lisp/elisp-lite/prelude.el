;;; prelude.el --- elisp-lite macros written in Elisp  -*- lexical-binding: t -*-

;; Loaded once when elisp-lite starts. Everything here is written from the behaviour described
;; in the Emacs Lisp Reference Manual and the cl-lib manual.

(defmacro when (cond &rest body)
  (list 'if cond (cons 'progn body)))

(defmacro unless (cond &rest body)
  (cons 'if (cons cond (cons nil body))))

(defmacro declare (&rest _) nil)
(defmacro declare-function (&rest _) nil)
(defmacro defgroup (&rest _) nil)
(defmacro defface (face spec doc &rest args)
  `(edom--defface ',face ,spec ,doc ',args))
(defmacro cl-declaim (&rest _) nil)
(defmacro with-eval-after-load (file &rest body)
  "Run BODY after FILE (a feature or a file name) loads, or now if it has."
  `(eval-after-load ,file (lambda () ,@body)))

(defmacro defsubst (name args &rest body) `(defun ,name ,args ,@body))
(defmacro define-inline (name args &rest body) `(defun ,name ,args ,@body))
(defmacro defcustom (sym val &optional doc &rest args)
  `(prog1 (defvar ,sym ,val ,doc)
     (edom--register-custom ',sym ',val ,doc ,(plist-get args :type) ,(plist-get args :group))))

;; User options (manual, "Customization Settings"): every `defcustom' is recorded with the
;; file that defined it, so that a package's options can be listed and set as edom settings
;; (docs/design/decisions/elisp-lite.md C-17).
(defvar edom-custom-variables nil
  "The user options defined so far, newest first: (SYMBOL FILE TYPE GROUP).")
(defun edom--register-custom (sym standard doc type group)
  (put sym 'standard-value (list standard))
  (put sym 'custom-type type)
  (when doc (put sym 'variable-documentation doc))
  (setq edom-custom-variables
        (cons (list sym load-file-name type group)
              (assq-delete-all sym edom-custom-variables))))
(defun custom-variable-p (sym) (and (get sym 'standard-value) t))
(defun customize-set-variable (sym value &optional _comment)
  (let ((setter (get sym 'custom-set)))
    (if setter (funcall setter sym value) (set-default sym value)))
  value)
(defmacro setopt (&rest pairs)
  (let (forms)
    (while pairs
      (push `(customize-set-variable ',(car pairs) ,(car (cdr pairs))) forms)
      (setq pairs (cdr (cdr pairs))))
    `(progn ,@(nreverse forms))))
(defun custom-set-variables (&rest args)
  (dolist (entry args)
    (customize-set-variable (car entry) (eval (car (cdr entry)) t))))
(defmacro defvar-local (sym val &optional doc)
  `(prog1 (defvar ,sym ,val ,doc) (make-variable-buffer-local ',sym)))
(defmacro setq-local (&rest pairs)
  (let (forms)
    (while pairs
      (push `(set (make-local-variable ',(car pairs)) ,(car (cdr pairs))) forms)
      (setq pairs (cdr (cdr pairs))))
    `(progn ,@(nreverse forms))))
(defmacro setq-default (&rest pairs)
  (let (forms)
    (while pairs
      (push `(set-default ',(car pairs) ,(car (cdr pairs))) forms)
      (setq pairs (cdr (cdr pairs))))
    `(progn ,@(nreverse forms))))
(defmacro define-obsolete-function-alias (old new &rest _) `(defalias ,old ,new))
(defmacro define-obsolete-variable-alias (old new &rest _) `(defvaralias ,old ,new))

(defmacro eval-when-compile (&rest body) `(progn ,@body))
(defmacro eval-and-compile (&rest body) `(progn ,@body))
(defmacro cl-eval-when (_when &rest body) `(progn ,@body))
(defmacro with-no-warnings (&rest body) `(progn ,@body))
(defmacro with-suppressed-warnings (_warnings &rest body) `(progn ,@body))
(defmacro cl-locally (&rest body) `(progn ,@body))
(defmacro save-restriction (&rest body) `(progn ,@body))
(defmacro with-silent-modifications (&rest body)
  "Run BODY with change hooks and read-only off, keeping the buffer's modified flag."
  (let ((modified (make-symbol "modified")))
    `(let* ((,modified (buffer-modified-p))
            (inhibit-read-only t)
            (inhibit-modification-hooks t))
       (unwind-protect (progn ,@body)
         (unless ,modified (restore-buffer-modified-p nil))))))
(defmacro combine-after-change-calls (&rest body) `(progn ,@body))
(defmacro combine-change-calls (_beg _end &rest body) `(progn ,@body))

;; `define-inline' (manual, "Inline Functions") defines an ordinary function here: its body
;; is used as the body of the function version, where `inline-quote' stands for its template
;; with every `,EXP' replaced by EXP, and the other inline forms reduce to their values.
(defun edom--inline-unquote (form)
  (cond ((and (consp form) (eq (car form) '\,)) (car (cdr form)))
        ((and (consp form) (eq (car form) 'quote)) form)
        ((consp form) (cons (edom--inline-unquote (car form))
                            (edom--inline-unquote (cdr form))))
        (t form)))
(defmacro inline-quote (form) (edom--inline-unquote form))
(defmacro inline-letevals (_vars &rest body) `(progn ,@body))
(defmacro inline-const-p (_exp) t)
(defmacro inline-const-val (exp) exp)
(defmacro inline-error (format &rest args) `(error ,format ,@args))

;; (dolist (VAR LIST [RESULT]) BODY...): BODY once for each element of LIST, bound to VAR;
;; then RESULT, with VAR nil.
(defmacro dolist (spec &rest body)
  (let ((rest (make-symbol "rest"))
        (var (car spec)))
    (list 'let (list (list rest (nth 1 spec)))
          (list 'while rest
                (cons 'let (cons (list (list var (list 'car rest)))
                                 (append body (list (list 'setq rest (list 'cdr rest)))))))
          (if (cdr (cdr spec))
              (cons 'let (cons (list (list var nil)) (cdr (cdr spec))))
            nil))))

(defmacro dotimes (spec &rest body)
  (let ((max (make-symbol "max"))
        (i (make-symbol "i")))
    `(let ((,max ,(nth 1 spec))
           (,i 0))
       (while (< ,i ,max)
         (let ((,(car spec) ,i))
           ,@body)
         (setq ,i (1+ ,i)))
       ,@(if (cdr (cdr spec))
             (list `(let ((,(car spec) ,max)) ,@(cdr (cdr spec))))))))

(defmacro ignore-errors (&rest body)
  `(condition-case nil (progn ,@body) (error nil)))

(defmacro ignore-error (condition &rest body)
  `(condition-case nil (progn ,@body) (,condition nil)))

(defmacro with-demoted-errors (format &rest body)
  (let ((err (make-symbol "err")))
    (if (stringp format)
        `(condition-case ,err (progn ,@body)
           (error (message ,format ,err) nil))
      `(condition-case ,err (progn ,format ,@body)
         (error (message "Error: %S" ,err) nil)))))

(defmacro condition-case-unless-debug (var form &rest handlers)
  `(condition-case ,var ,form ,@handlers))

(defmacro save-match-data (&rest body)
  `(edom--save-match-data (lambda () ,@body)))
(defmacro save-excursion (&rest body)
  `(edom--save-excursion (lambda () ,@body)))
(defmacro save-current-buffer (&rest body)
  `(edom--save-current-buffer (lambda () ,@body)))
(defmacro save-mark-and-excursion (&rest body)
  "Like `save-excursion', and also restore the mark and whether it is active."
  (let ((mark (make-symbol "mark")) (active (make-symbol "active")))
    `(let ((,mark (marker-position (mark-marker))) (,active mark-active))
       (unwind-protect (edom--save-excursion (lambda () ,@body))
         (set-marker (mark-marker) ,mark)
         (setq mark-active ,active)))))
(defmacro with-syntax-table (table &rest body)
  `(edom--with-syntax-table ,table (lambda () ,@body)))
(defmacro with-temp-buffer (&rest body)
  `(edom--with-temp-buffer (lambda () ,@body)))
(defmacro with-current-buffer (buffer &rest body)
  `(edom--with-buffer ,buffer (lambda () ,@body)))
(defmacro with-output-to-string (&rest body)
  `(edom--with-output-to-string (lambda () ,@body)))

;; if-let and friends (manual, "Conditionals"). A binding is SYMBOL, (SYMBOL EXPR) or
;; (EXPR); each is bound to (and PREVIOUS EXPR).
(defun edom--if-let-bindings (varlist)
  (let ((prev t) res)
    (dolist (b varlist)
      (let ((b (cond ((symbolp b) (list b b))
                     ((null (cdr b)) (list (make-symbol "s") (car b)))
                     ((eq (car b) '_) (list (make-symbol "s") (car (cdr b))))
                     (t b))))
        (when (cdr (cdr b))
          (signal 'error (cons "`let' bindings can have only one value-form" b)))
        (push (list (car b) (list 'and prev (car (cdr b)))) res)
        (setq prev (car b))))
    (cons (nreverse res) prev)))

(defmacro if-let* (varlist then &rest else)
  (if varlist
      (let ((r (edom--if-let-bindings varlist)))
        `(let* ,(car r) (if ,(cdr r) ,then ,@else)))
    `(let* () (if t ,then ,@else))))

(defmacro if-let (spec then &rest else)
  ;; The old single-binding form (if-let (VAR EXPR) ...) is accepted too.
  `(if-let* ,(if (and (consp spec) (symbolp (car spec)) (car spec) (cdr spec)
                      (null (cdr (cdr spec))) (not (consp (car spec))))
                 (list spec)
               spec)
       ,then ,@else))

;; One BODY form is the THEN form as it is (the expansion Emacs's suites check).
(defun edom--body-form (body) (if (cdr body) `(progn ,@body) (car body)))
(defmacro when-let* (varlist &rest body)
  `(if-let* ,varlist ,(edom--body-form body)))
(defmacro when-let (spec &rest body)
  `(if-let ,spec ,(edom--body-form body)))
(defmacro and-let* (varlist &rest body)
  (if varlist
      (let ((r (edom--if-let-bindings varlist)))
        `(let* ,(car r) (if ,(cdr r) ,(if body `(progn ,@body) (cdr r)))))
    (if body `(progn ,@body) t)))

(defmacro thread-first (&rest forms)
  (let ((acc (car forms)))
    (dolist (f (cdr forms))
      (setq acc (if (consp f) `(,(car f) ,acc ,@(cdr f)) (list f acc))))
    acc))

(defmacro thread-last (&rest forms)
  (let ((acc (car forms)))
    (dolist (f (cdr forms))
      (setq acc (if (consp f) `(,@f ,acc) (list f acc))))
    acc))

(defmacro letrec (bindings &rest body)
  `(let ,(mapcar (lambda (b) (if (consp b) (car b) b)) bindings)
     ,@(delq nil (mapcar (lambda (b) (if (consp b) `(setq ,(car b) ,(car (cdr b))))) bindings))
     ,@body))

(defmacro dlet (bindings &rest body)
  `(progn
     ,@(mapcar (lambda (b) `(defvar ,(if (consp b) (car b) b))) bindings)
     (let ,bindings ,@body)))


;; Blocks. A block is a catch on a tag derived from the block's name.
(defun edom--block-tag (name)
  (intern (format "--cl-block-%s--" name)))

(defmacro cl-block (name &rest body)
  `(catch ',(edom--block-tag name) ,@body))
(defmacro cl-return-from (name &optional result)
  `(throw ',(edom--block-tag name) ,result))
(defmacro cl-return (&optional result)
  `(cl-return-from nil ,result))
(defmacro cl-dolist (spec &rest body)
  `(cl-block nil (dolist ,spec ,@body)))
(defmacro cl-dotimes (spec &rest body)
  `(cl-block nil (dotimes ,spec ,@body)))

(defmacro cl-assert (form &optional show-args string &rest args)
  (let ((failure (if string
                     (cons 'error (cons string args))
                   (list 'signal ''cl-assertion-failed (list 'list (list 'quote form))))))
    `(progn (or ,form ,failure) nil)))

(defmacro cl-check-type (form type &optional _string)
  `(unless (cl-typep ,form ',type)
     (signal 'wrong-type-argument (list ',type ,form ',form))))

(defmacro cl-psetq (&rest pairs)
  (let (temps sets)
    (while pairs
      (let ((tmp (make-symbol "tmp")))
        (push (list tmp (car (cdr pairs))) temps)
        (push `(setq ,(car pairs) ,tmp) sets))
      (setq pairs (cdr (cdr pairs))))
    `(let ,(nreverse temps) ,@(nreverse sets) nil)))

(defmacro cl-psetf (&rest pairs)
  (let (temps sets)
    (while pairs
      (let ((tmp (make-symbol "tmp")))
        (push (list tmp (car (cdr pairs))) temps)
        (push `(setf ,(car pairs) ,tmp) sets))
      (setq pairs (cdr (cdr pairs))))
    `(let ,(nreverse temps) ,@(nreverse sets) nil)))

(defmacro cl-rotatef (&rest places)
  (if (cdr places)
      (let ((first (make-symbol "first")) sets (ps places))
        (while (cdr ps)
          (push `(setf ,(car ps) ,(car (cdr ps))) sets)
          (setq ps (cdr ps)))
        `(let ((,first ,(car places)))
           ,@(nreverse sets)
           (setf ,(car ps) ,first)
           nil))))

(defmacro cl-shiftf (place &rest more)
  (if more
      `(prog1 ,place (setf ,place (cl-shiftf ,@more)))
    place))

(defmacro cl-multiple-value-bind (vars form &rest body)
  (let ((v (make-symbol "values")) (i -1))
    `(let* ((,v ,form)
            ,@(mapcar (lambda (var) (setq i (1+ i)) `(,var (nth ,i ,v))) vars))
       ,@body)))

(defmacro cl-multiple-value-setq (vars form)
  (let ((v (make-symbol "values")) (i -1))
    `(let ((,v ,form))
       ,@(mapcar (lambda (var) (setq i (1+ i)) `(setq ,var (nth ,i ,v))) vars)
       (car ,v))))

(defmacro cl-do (steps end &rest body)
  `(cl-block nil
     (let ,(mapcar (lambda (s) (if (consp s) (list (car s) (car (cdr s))) s)) steps)
       (while (not ,(car end))
         ,@body
         (cl-psetq ,@(apply #'append
                            (mapcar (lambda (s)
                                      (if (and (consp s) (cdr (cdr s)))
                                          (list (car s) (car (cdr (cdr s))))))
                                    steps))))
       ,@(cdr end))))

;; Modes are lib/modes.el.

;; Faces (manual, "Defining Faces"): a face is recorded with its spec and documentation,
;; and `facep' knows it. What a face looks like is edom's face registry's business, which
;; Elisp faces do not reach yet (C-22 round 3).
(defvar edom--faces nil)
(defun edom--defface (face spec doc args)
  (unless (get face 'edom-face)
    (put face 'edom-face t)
    (setq edom--faces (cons face edom--faces)))
  (put face 'face-defface-spec spec)
  (when doc (put face 'face-documentation doc))
  (let ((inherit (plist-get args :inherit))) (when inherit (put face 'edom-face-inherit inherit)))
  face)
(defun facep (face) (and (symbolp face) face (get face 'edom-face) t))
(defun face-list () (copy-sequence edom--faces))
(defun face-documentation (face) (get face 'face-documentation))

;; Customization metadata (manual, "Customization Settings").
(defun custom-add-option (symbol option)
  "Record OPTION as one of the values Customize suggests for SYMBOL (once only)."
  (let ((known (get symbol 'custom-options)))
    (unless (member option known)
      (put symbol 'custom-options (append known (list option))))))
(defun custom-autoload (symbol load &optional noset)
  "Note that the option SYMBOL is defined by loading LOAD, so that customizing it loads
LOAD first; NOSET says setting it need not load LOAD."
  (put symbol 'custom-loads (delete-dups (append (get symbol 'custom-loads) (list load))))
  (put symbol 'custom-autoload (if noset 'noset t)))

(defun bound-and-true-p-value (sym) (and (boundp sym) (symbol-value sym)))
(defmacro bound-and-true-p (var) `(and (boundp ',var) ,var))
(defun nreconc (a b) (nconc (nreverse a) b))
(defun cl-revappend (a b) (nconc (reverse a) b))
(defun cl-nreconc (a b) (nconc (nreverse a) b))
(defun cl-constantly (v) (lambda (&rest _) v))
(defun cl-equalp (a b)
  (cond ((and (stringp a) (stringp b)) (string= (downcase a) (downcase b)))
        ((and (numberp a) (numberp b)) (= a b))
        ((and (consp a) (consp b))
         (and (cl-equalp (car a) (car b)) (cl-equalp (cdr a) (cdr b))))
        (t (equal a b))))

(defun apply-partially (fun &rest args)
  (lambda (&rest more) (apply fun (append args more))))
