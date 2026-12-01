;;; modes.el --- major and minor modes for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual, "Major and Minor Modes" ("Mode Hooks",
;; "Derived Modes", "Basic Major Modes", "Defining Minor Modes", "Keymaps and Minor Modes")
;; and "Abbrev Tables". Modes here are Elisp's: their keymaps, syntax tables and abbrev
;; tables are data in the current buffer, and their hooks run. The core's own modes and
;; keymaps are not connected to them yet (round 3 of C-22): a mode's keymap does not
;; reach the keys edom reads.

;;;; Mode hooks ("Mode Hooks").

(defvar delay-mode-hooks nil
  "Non-nil while the mode hooks `run-mode-hooks' would run are put off.")
(defvar-local delayed-mode-hooks nil
  "The hooks put off by `delay-mode-hooks', most recent first.")
(defvar-local delayed-after-hook-functions nil
  "The `:after-hook' forms put off by `delay-mode-hooks', as functions, most recent first.")
(defvar change-major-mode-hook nil)
(defvar change-major-mode-after-body-hook nil)
(defvar after-change-major-mode-hook nil)

(defmacro delay-mode-hooks (&rest body)
  "Run BODY with the mode hooks `run-mode-hooks' would run put off until the next
`run-mode-hooks' outside it."
  `(progn (make-local-variable 'delay-mode-hooks)
          (let ((delay-mode-hooks t)) ,@body)))

(defun run-mode-hooks (&rest hooks)
  "Run HOOKS as a major mode's hooks: while `delay-mode-hooks' only remember them; else
run `change-major-mode-after-body-hook', the hooks put off and HOOKS, then
`after-change-major-mode-hook' and the `:after-hook' forms put off."
  (if delay-mode-hooks
      (dolist (h hooks) (push h delayed-mode-hooks))
    (let ((all (append (reverse delayed-mode-hooks) hooks))
          (after (reverse delayed-after-hook-functions)))
      (setq delayed-mode-hooks nil)
      (setq delayed-after-hook-functions nil)
      (apply #'run-hooks 'change-major-mode-after-body-hook all)
      (run-hooks 'after-change-major-mode-hook)
      (dolist (f after) (funcall f)))))

(defun kill-all-local-variables (&optional kill-permanent)
  "Run `change-major-mode-hook', then make the current buffer's variables lose their
local values, except those whose `permanent-local' property is non-nil (unless
KILL-PERMANENT). The local keymap is then nil, the syntax table the standard one and the
abbrev table `fundamental-mode-abbrev-table'."
  (run-hooks 'change-major-mode-hook)
  (edom--kill-local-variables kill-permanent)
  (set-syntax-table (standard-syntax-table))
  nil)

;;;; Abbrev tables ("Abbrev Tables", "Defining Abbrevs"). Tables are data here: abbrevs
;; are defined and looked up, but nothing expands them as you type.

(defvar abbrev-table-name-list nil)
(defvar abbrev-minor-mode-table-alist nil)

(defun make-abbrev-table (&optional props)
  "A new, empty abbrev table with the properties in the plist PROPS."
  (record 'abbrev-table (make-hash-table :test 'equal) (copy-sequence props)))
(defun abbrev-table-p (object)
  (and (recordp object) (eq (aref object 0) 'abbrev-table)))
(defun edom--check-abbrev-table (table)
  (unless (abbrev-table-p table) (signal 'wrong-type-argument (list 'abbrev-table-p table)))
  table)
(defun abbrev-table-get (table prop)
  (plist-get (aref (edom--check-abbrev-table table) 2) prop))
(defun abbrev-table-put (table prop val)
  (aset (edom--check-abbrev-table table) 2 (plist-put (aref table 2) prop val))
  val)
(defun define-abbrev (table abbrev expansion &optional hook &rest props)
  "Define ABBREV in TABLE to expand to EXPANSION, calling HOOK after it expands."
  (puthash abbrev (list expansion hook props) (aref (edom--check-abbrev-table table) 1))
  abbrev)
(defun define-abbrev-table (tablename definitions &optional docstring &rest props)
  "Make the variable TABLENAME hold an abbrev table (keeping the one it holds, if any),
set the table's properties PROPS, and define in it each of DEFINITIONS, lists (ABBREV
EXPANSION [HOOK PROPS...]) as `define-abbrev' takes them. DOCSTRING documents the
variable; a keyword in its place starts PROPS."
  (when (keywordp docstring)
    (setq props (cons docstring props) docstring nil))
  (let ((table (and (boundp tablename) (symbol-value tablename))))
    (unless (abbrev-table-p table)
      (setq table (make-abbrev-table))
      (set-default tablename table))
    (unless (memq tablename abbrev-table-name-list)
      (setq abbrev-table-name-list (cons tablename abbrev-table-name-list)))
    (when docstring (put tablename 'variable-documentation docstring))
    (while props
      (abbrev-table-put table (car props) (car (cdr props)))
      (setq props (cdr (cdr props))))
    (mapc (lambda (definition) (apply #'define-abbrev table definition)) definitions)
    nil))
(defun clear-abbrev-table (table)
  (clrhash (aref (edom--check-abbrev-table table) 1))
  nil)
(defun abbrev--table-symbols (table)
  (let (names) (maphash (lambda (k _v) (push k names)) (aref table 1)) names))
(defun abbrev-expansion (abbrev &optional table)
  "The expansion of ABBREV in TABLE (default `local-abbrev-table') or its parents, or nil."
  (let ((tables (list (or table local-abbrev-table))) found)
    (while (and tables (not found))
      (let ((tb (pop tables)))
        (when (abbrev-table-p tb)
          (let ((e (gethash abbrev (aref tb 1))))
            (if e (setq found (car e))
              (setq tables (append tables (abbrev-table-get tb :parents))))))))
    found))

(define-abbrev-table 'global-abbrev-table nil)
(define-abbrev-table 'fundamental-mode-abbrev-table nil)
(defvar-local local-abbrev-table fundamental-mode-abbrev-table)

;;;; Major modes ("Major Modes", "Derived Modes").

(defvar-local major-mode 'fundamental-mode)
(defvar-local mode-name "Fundamental")

(defun derived-mode-set-parent (mode parent)
  "Make PARENT the parent of major mode MODE."
  (put mode 'derived-mode-parent parent))
(defun derived-mode-add-parents (mode extra-parents)
  "Make the modes in EXTRA-PARENTS further parents of MODE, after its own parent."
  (put mode 'derived-mode-extra-parents extra-parents))

(defun derived-mode-all-parents (mode)
  "MODE and every mode it derives from, nearest first. An alias of a mode (made with
`defalias') derives from the mode it names."
  (let ((queue (list mode)) (seen nil))
    (while queue
      (let ((m (pop queue)))
        (unless (memq m seen)
          (push m seen)
          (let ((alias (and (fboundp m) (symbol-function m))))
            (setq queue (append queue
                                (and alias (symbolp alias) (list alias))
                                (let ((p (get m 'derived-mode-parent))) (and p (list p)))
                                (copy-sequence (get m 'derived-mode-extra-parents))))))))
    (nreverse seen)))

(defun provided-mode-derived-p (mode &rest modes)
  "Non-nil if MODE is, or derives from, one of MODES: the first such mode MODE meets
going up its parents. MODES may also be given as a single list."
  (when (and (consp (car modes)) (null (cdr modes))) (setq modes (car modes)))
  (let ((parents (derived-mode-all-parents mode)) found)
    (while (and parents (not found))
      (when (memq (car parents) modes) (setq found (car parents)))
      (setq parents (cdr parents)))
    found))

(defun derived-mode-p (&rest modes)
  "Non-nil if the current buffer's major mode is, or derives from, one of MODES."
  (apply #'provided-mode-derived-p major-mode modes))

;; A mode run inside another's set-up keeps the outer binding of `delay-mode-hooks' when
;; it kills the buffer's local variables.
(put 'delay-mode-hooks 'permanent-local t)

(defun edom--mode-variable-value (mode suffix)
  "The value of the variable MODE-SUFFIX, or nil if it is unbound."
  (let ((name (intern (format "%s-%s" mode suffix))))
    (and (boundp name) (symbol-value name))))

(defun edom--derived-mode-adopt (child parent kinds)
  "Give CHILD's keymap, syntax table and abbrev table (those of KINDS: `map',
`syntax-table', `abbrev-table') PARENT's as their parent, unless one already has a parent
of its own or is PARENT's very table. Done when CHILD runs, so PARENT may be defined
after CHILD."
  (when parent
    (dolist (kind kinds)
      (let ((mine (edom--mode-variable-value child kind))
            (theirs (edom--mode-variable-value parent kind)))
        (unless (or (null mine) (null theirs) (eq mine theirs))
          (cond
           ((eq kind 'map)
            (when (and (keymapp mine) (keymapp theirs) (null (keymap-parent mine)))
              (set-keymap-parent mine theirs)))
           ((eq kind 'syntax-table)
            (when (and (syntax-table-p mine) (syntax-table-p theirs)
                       (memq (syntax-table-parent mine) (list nil (standard-syntax-table))))
              (set-char-table-parent mine theirs)))
           ((eq kind 'abbrev-table)
            (when (and (abbrev-table-p mine) (abbrev-table-p theirs)
                       (null (abbrev-table-get mine :parents)))
              (abbrev-table-put mine :parents (list theirs))))))))))

(defmacro define-derived-mode (child parent name &rest rest)
  "Define CHILD as a major mode based on PARENT (nil for none), shown as NAME. REST is an
optional docstring, then keyword arguments (`:syntax-table', `:abbrev-table',
`:after-hook', `:interactive', `:group'), then the body CHILD runs after PARENT's set-up.
CHILD gets the variables CHILD-map, CHILD-syntax-table, CHILD-abbrev-table and CHILD-hook
(the tables only when no keyword supplies them)."
  (let ((doc (and (stringp (car rest)) (cdr rest) (pop rest)))
        (options nil))
    (when (and (null doc) (stringp (car rest)) (null (cdr rest)))
      (setq doc (pop rest)))
    (while (keywordp (car rest))
      (setq options (cons (cons (car rest) (car (cdr rest))) options)
            rest (cdr (cdr rest))))
    (let* ((map (intern (format "%s-map" child)))
           (syntax (intern (format "%s-syntax-table" child)))
           (abbrev (intern (format "%s-abbrev-table" child)))
           (hook (intern (format "%s-hook" child)))
           (syntax-given (assq :syntax-table options))
           (abbrev-given (assq :abbrev-table options))
           (after (cdr (assq :after-hook options)))
           (interactive (let ((o (assq :interactive options))) (if o (cdr o) t)))
           (kinds (append '(map) (unless syntax-given '(syntax-table))
                          (unless abbrev-given '(abbrev-table)))))
      `(progn
         (defvar ,hook nil
           ,(format "Functions `%s' runs once it is set up, after its parents' hooks." child))
         (defvar ,map (make-sparse-keymap) ,(format "The keys of `%s'." child))
         ,@(unless syntax-given
             `((defvar ,syntax (make-syntax-table)
                 ,(format "The syntax table `%s' uses." child))))
         ,@(unless abbrev-given
             `((defvar ,abbrev nil ,(format "The abbrevs `%s' uses." child))
               (define-abbrev-table ',abbrev nil)))
         ,@(when parent
             `((derived-mode-set-parent ',child ',parent)
               (let ((class (get ',parent 'mode-class)))
                 (when class (put ',child 'mode-class class)))))
         (defun ,child ()
           ,(or doc (if parent
                        (format "The %s major mode, built on `%s'." name parent)
                      (format "The %s major mode." name)))
           ,@(when interactive '((interactive)))
           (let ((delay-mode-hooks t))
             ,(if parent (list parent) '(kill-all-local-variables))
             (setq major-mode ',child)
             (setq mode-name ,name)
             (edom--derived-mode-adopt ',child ',parent ',kinds)
             (use-local-map ,map)
             ,(cond ((not syntax-given) `(set-syntax-table ,syntax))
                    ((cdr syntax-given) `(set-syntax-table ,(cdr syntax-given)))
                    ((null parent) '(set-syntax-table (standard-syntax-table))))
             ,(cond ((not abbrev-given) `(setq local-abbrev-table ,abbrev))
                    ((cdr abbrev-given) `(setq local-abbrev-table ,(cdr abbrev-given)))
                    ((null parent) '(setq local-abbrev-table fundamental-mode-abbrev-table)))
             ,@rest)
           ,@(when after
               `((push (lambda () ,after) delayed-after-hook-functions)))
           (run-mode-hooks ',hook))
         ',child))))

(defvar fundamental-mode-hook nil)
(defun fundamental-mode ()
  "The plain major mode: no keys, syntax or abbrevs of its own."
  (interactive)
  (kill-all-local-variables)
  (run-mode-hooks))

;; The basic major modes ("Basic Major Modes").
(defvar-local buffer-read-only nil)
(define-derived-mode text-mode nil "Text"
  "The base of the modes for prose: notes, mail, markup.")
(define-derived-mode prog-mode nil "Prog"
  "The base of the modes for program source.")
(define-derived-mode special-mode nil "Special"
  "The base of the modes for read-only buffers that a program fills in, such as listings."
  (setq buffer-read-only t))
;; Modes based on `special-mode' are special too ("Major Mode Conventions").
(put 'special-mode 'mode-class 'special)
(define-key special-mode-map "q" 'quit-window)
(define-key special-mode-map "g" 'revert-buffer)

;;;; Minor modes ("Defining Minor Modes", "Keymaps and Minor Modes").

(defvar minor-mode-list nil "The minor modes defined so far.")
(defvar minor-mode-alist nil "Elements (MODE-VARIABLE LIGHTER) for the mode line.")
(defvar minor-mode-map-alist nil "Elements (MODE-VARIABLE . KEYMAP).")
(defvar minor-mode-overriding-map-alist nil)
(make-variable-buffer-local 'minor-mode-overriding-map-alist)
(defvar emulation-mode-map-alists nil)
(defvar global-minor-modes nil "The global minor modes that are on.")
(defvar-local local-minor-modes nil "The buffer-local minor modes that are on here.")

(defun add-minor-mode (toggle name &optional keymap _after toggle-fun)
  "Register a minor mode: TOGGLE is its variable, NAME its lighter, KEYMAP its keymap.
TOGGLE-FUN (default TOGGLE) is the command that toggles it."
  (unless (memq toggle minor-mode-list) (push toggle minor-mode-list))
  (when toggle-fun (put toggle :minor-mode-function toggle-fun))
  (when name
    (let ((e (assq toggle minor-mode-alist)))
      (if e (setcdr e (list name)) (push (list toggle name) minor-mode-alist))))
  (when keymap
    (let ((e (assq toggle minor-mode-map-alist)))
      (if e (setcdr e keymap) (push (cons toggle keymap) minor-mode-map-alist)))))

(defun easy-mmode-define-keymap (bindings &optional _args)
  "A keymap of BINDINGS, an alist (KEY . DEFINITION), or BINDINGS if it is a keymap."
  (if (keymapp bindings) bindings
    (let ((map (make-sparse-keymap)))
      (dolist (b bindings) (define-key map (car b) (cdr b)))
      map)))

(defun edom--minor-mode-arg (arg current)
  "The state ARG asks a minor mode for: toggle CURRENT for `toggle', off for a number
below 1, else on (nil and other values included)."
  (if (eq arg 'toggle)
      (not current)
    (not (and (numberp arg) (< arg 1)))))

(defmacro define-minor-mode (mode doc &rest body)
  "Define MODE as a minor mode, as the manual's \"Defining Minor Modes\" describes."
  (let ((init-value nil) (lighter nil) (global nil) (keymap nil) (variable nil)
        (after-hook nil) (interactive t) (keys nil)
        (hook (intern (format "%s-hook" mode)))
        (hook-on (intern (format "%s-on-hook" mode)))
        (hook-off (intern (format "%s-off-hook" mode)))
        (map-sym (intern (format "%s-map" mode))))
    ;; The old positional arguments INIT-VALUE LIGHTER KEYMAP before any keyword.
    (unless (keywordp (car body))
      (when (and body (not (consp (car body))) (cdr body))
        (setq init-value (car body) body (cdr body))
        (when (and body (not (keywordp (car body))))
          (setq lighter (car body) body (cdr body))
          (when (and body (not (keywordp (car body))))
            (setq keymap (car body) body (cdr body))))))
    (while (keywordp (car body))
      (let ((k (car body)) (v (car (cdr body))))
        (setq body (cdr (cdr body)))
        (cond ((eq k :init-value) (setq init-value v))
              ((eq k :lighter) (setq lighter v))
              ((eq k :global) (setq global v))
              ((eq k :keymap) (setq keymap v))
              ((eq k :variable) (setq variable v))
              ((eq k :after-hook) (setq after-hook v))
              ((eq k :interactive) (setq interactive v))
              (t (setq keys (cons v (cons k keys)))))))
    (let* ((getter (cond ((null variable) mode)
                         ((symbolp variable) variable)
                         (t (car variable))))
           (setter (lambda (val)
                     (cond ((null variable) `(setq ,mode ,val))
                           ((symbolp variable) `(setq ,variable ,val))
                           (t `(funcall #',(cdr variable) ,val)))))
           (map-form (cond ((null keymap) `(and (boundp ',map-sym) ,map-sym))
                           ((symbolp keymap) keymap)
                           (t map-sym))))
      `(progn
         ,@(unless variable
             (if global
                 `((defcustom ,mode ,init-value ,(format "Whether `%s' is on." mode)
                     :type 'boolean))
               `((defvar-local ,mode ,init-value ,(format "Whether `%s' is on." mode)))))
         (defvar ,hook nil ,(format "Functions run each time `%s' is switched, on or off." mode))
         (defvar ,hook-on nil ,(format "Functions run when `%s' is switched on." mode))
         (defvar ,hook-off nil ,(format "Functions run when `%s' is switched off." mode))
         ,@(when (and keymap (not (symbolp keymap)))
             `((defvar ,map-sym (easy-mmode-define-keymap ,keymap)
                 ,(format "The keys of `%s'." mode))))
         (defun ,mode (&optional arg)
           ,(or doc (format "Switch `%s' on or off." mode))
           ,@(when interactive
               '((interactive (list (if current-prefix-arg
                                        (prefix-numeric-value current-prefix-arg)
                                      'toggle)))))
           ,(funcall setter `(edom--minor-mode-arg arg ,getter))
           ,(if global
                `(setq global-minor-modes
                       (if ,getter (cons ',mode (delq ',mode global-minor-modes))
                         (delq ',mode global-minor-modes)))
              `(setq local-minor-modes
                     (if ,getter (cons ',mode (delq ',mode local-minor-modes))
                       (delq ',mode local-minor-modes))))
           ,@body
           (run-hooks ',hook (if ,getter ',hook-on ',hook-off))
           ,@(when after-hook (list after-hook))
           ,getter)
         (add-minor-mode ',mode ,lighter ,map-form)
         ',mode))))

(defmacro define-globalized-minor-mode (global mode turn-on &rest body)
  "Define GLOBAL as a global minor mode that turns MODE on, with TURN-ON, in every
buffer, and in each buffer whose major mode starts while GLOBAL is on. `:predicate' says
in which major modes: t (all), nil (none), or a list of modes, where `(not MODES...)'
excludes and a mode stands for the modes derived from it too."
  (let ((keys nil) (predicate t)
        (enable (intern (format "%s-enable-in-buffer" global))))
    (while (keywordp (car body))
      (let ((k (car body)) (v (car (cdr body))))
        (setq body (cdr (cdr body)))
        (if (eq k :predicate) (setq predicate v)
          (setq keys (cons v (cons k keys))))))
    `(progn
       (defun ,enable ()
         (when (and ,global (edom--globalized-mode-wants-p ,predicate))
           (funcall #',turn-on)))
       (define-minor-mode ,global
         ,(format "Switch `%s' on or off in every buffer." mode)
         :global t ,@(nreverse keys)
         (if ,global
             (add-hook 'after-change-major-mode-hook #',enable)
           (remove-hook 'after-change-major-mode-hook #',enable))
         (dolist (buf (buffer-list))
           (with-current-buffer buf
             (if ,global (,enable) (when (and (boundp ',mode) ,mode) (,mode -1)))))
         ,@body))))

(defun edom--globalized-mode-wants-p (predicate)
  (cond ((eq predicate t) t)
        ((null predicate) nil)
        ((functionp predicate) (funcall predicate))
        (t (let ((answer nil) (done nil))
             (while (and predicate (not done))
               (let ((p (pop predicate)))
                 (cond ((eq p t) (setq answer t done t))
                       ((and (consp p) (eq (car p) 'not))
                        (when (apply #'derived-mode-p (cdr p)) (setq answer nil done t)))
                       ((derived-mode-p p) (setq answer t done t)))))
             answer))))

(defalias 'define-global-minor-mode #'define-globalized-minor-mode)

;;;; Font lock ("Font Lock Mode"). elisp-lite does not fontify yet (C-22 round 3): no
;; buffer has `font-lock-mode' on, and the commands that fontify are unbound and say so.
;; The keywords a library adds are kept, as the manual says where, for when it does.

(defvar-local font-lock-mode nil)
(defvar-local font-lock-defaults nil)
(defvar-local font-lock-keywords nil)
(defvar-local font-lock-keywords-case-fold-search nil)
(defvar-local font-lock-syntax-table nil)
(defvar-local font-lock-multiline nil)
(defvar font-lock-keywords-alist nil
  "Elements (MODE (KEYWORDS . HOW)...): keywords `font-lock-add-keywords' added for MODE.")
(defvar font-lock-removed-keywords-alist nil
  "Elements (MODE KEYWORDS...): keywords `font-lock-remove-keywords' removed for MODE.")
(dolist (face '(font-lock-comment-face font-lock-comment-delimiter-face font-lock-string-face
                font-lock-doc-face font-lock-doc-markup-face font-lock-keyword-face
                font-lock-builtin-face font-lock-function-name-face font-lock-function-call-face
                font-lock-variable-name-face font-lock-variable-use-face font-lock-type-face
                font-lock-constant-face font-lock-warning-face font-lock-negation-char-face
                font-lock-preprocessor-face font-lock-escape-face font-lock-number-face
                font-lock-operator-face font-lock-property-name-face font-lock-property-use-face
                font-lock-punctuation-face font-lock-bracket-face font-lock-delimiter-face
                font-lock-misc-punctuation-face font-lock-regexp-grouping-backslash
                font-lock-regexp-grouping-construct))
  (set face face)
  (edom--defface face nil nil nil))

(defun font-lock-add-keywords (mode keywords &optional how)
  "Add KEYWORDS to MODE's (nil: the current buffer's) font-lock keywords: at the end if
HOW is `append' or another non-nil value, else at the start; with `set', instead of them."
  (if mode
      (let ((e (assq mode font-lock-keywords-alist)))
        (if e (setcdr e (append (cdr e) (list (cons keywords how))))
          (push (list mode (cons keywords how)) font-lock-keywords-alist)))
    (setq font-lock-keywords
          (cond ((eq how 'set) (copy-sequence keywords))
                (how (append font-lock-keywords keywords))
                (t (append keywords font-lock-keywords))))))

(defun font-lock-remove-keywords (mode keywords)
  "Remove KEYWORDS from MODE's (nil: the current buffer's) font-lock keywords."
  (if mode
      (let ((e (assq mode font-lock-keywords-alist)))
        (when e
          (setcdr e (delq nil (mapcar (lambda (k) (unless (equal (car k) keywords) k))
                                      (cdr e)))))
        (let ((r (assq mode font-lock-removed-keywords-alist)))
          (if r (setcdr r (append (cdr r) (list keywords)))
            (push (list mode keywords) font-lock-removed-keywords-alist))))
    (setq font-lock-keywords
          (delq nil (mapcar (lambda (k) (unless (member k keywords) k)) font-lock-keywords)))))

(defun font-lock-flush (&optional _beg _end)
  "Declare the region's fontification out of date. No buffer is fontified, so nothing is."
  nil)
