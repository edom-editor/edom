;;; subr.el --- more of subr, subr-x, cl-lib and macroexp for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual and the cl-lib manual; the section each
;; group comes from is named above it.

;;;; Backquote ("Backquote"): the symbols the reader gives `, , and ,@.
(defconst backquote-backquote-symbol '\`)
(defconst backquote-unquote-symbol '\,)
(defconst backquote-splice-symbol '\,@)

;;;; Conditionals ("Conditionals", "Control Structures").
(defun xor (cond1 cond2)
  "Non-nil if exactly one of COND1 and COND2 is non-nil: that one."
  (cond ((not cond1) cond2) ((not cond2) cond1)))

(defmacro static-if (condition then-form &rest else-forms)
  "THEN-FORM if CONDITION, evaluated when the macro is expanded, is non-nil; else ELSE-FORMS."
  (if (eval condition t) then-form (cons 'progn else-forms)))

(defmacro static-when (condition &rest body)
  (if (eval condition t) (cons 'progn body) nil))
(defmacro static-unless (condition &rest body)
  (if (eval condition t) nil (cons 'progn body)))

(defmacro while-let (spec &rest body)
  "Run BODY again and again for as long as the bindings of SPEC (as `if-let' takes
them) are all non-nil; nil."
  (let ((stop (make-symbol "stop")))
    `(let ((,stop nil))
       (while (not ,stop)
         (if-let ,spec (progn ,@body) (setq ,stop t)))
       nil)))

(defmacro with-memoization (place &rest code)
  "The value of PLACE if non-nil, else the value of CODE, stored in PLACE."
  `(or ,place (setf ,place (progn ,@code))))

;;;; named-let ("Local Functions"): calls in tail position become a loop, so that deep
;;;; recursion through them does not grow the stack.
(defun edom--named-let-tail (name vars again forms)
  "FORMS with the calls to NAME in tail position rewritten to set VARS and AGAIN."
  (let ((rev (reverse forms)))
    (when rev
      (setcar rev (edom--named-let-tail-1 name vars again (car rev))))
    (nreverse rev)))

(defun edom--named-let-tail-1 (name vars again form)
  (cond
   ((not (consp form)) form)
   ((eq (car form) name)
    (let ((args (cdr form)) (sets nil) (vs vars))
      (while vs
        (push (car vs) sets) (push (car args) sets)
        (setq vs (cdr vs) args (cdr args)))
      `(progn (cl-psetq ,@(nreverse sets)) (setq ,again t) nil)))
   ((memq (car form) '(progn let let* save-excursion save-current-buffer save-match-data))
    (if (memq (car form) '(let let*))
        `(,(car form) ,(nth 1 form) ,@(edom--named-let-tail name vars again (nthcdr 2 form)))
      `(,(car form) ,@(edom--named-let-tail name vars again (cdr form)))))
   ((eq (car form) 'if)
    `(if ,(nth 1 form) ,(edom--named-let-tail-1 name vars again (nth 2 form))
       ,@(edom--named-let-tail name vars again (nthcdr 3 form))))
   ((memq (car form) '(when unless))
    `(,(car form) ,(nth 1 form) ,@(edom--named-let-tail name vars again (nthcdr 2 form))))
   ((eq (car form) 'cond)
    (let* ((clauses (cdr form)) (n (length clauses)) (i 0))
      (cons 'cond
            (mapcar (lambda (clause)
                      (setq i (1+ i))
                      (cond
                       ((cdr clause)
                        (cons (car clause)
                              (edom--named-let-tail name vars again (cdr clause))))
                       ;; (TEST) as the last clause: its value is the result.
                       ((= i n) (list t (edom--named-let-tail-1 name vars again (car clause))))
                       (t clause)))
                    clauses))))
   ((eq (car form) 'or)
    (if (cdr form)
        (let ((rev (reverse (cdr form))))
          (setcar rev (edom--named-let-tail-1 name vars again (car rev)))
          (cons 'or (nreverse rev)))
      form))
   ((eq (car form) 'and)
    (if (cdr form)
        (let ((rev (reverse (cdr form))))
          (setcar rev (edom--named-let-tail-1 name vars again (car rev)))
          (cons 'and (nreverse rev)))
      form))
   (t form)))

(defmacro named-let (name bindings &rest body)
  "Loop with NAME bound as a function of BINDINGS' variables, called first with their values."
  ;; Each iteration binds the variables afresh (closures made in one keep its values);
  ;; a tail call sets the loop's own copies, which no binding in BODY can shadow.
  (let* ((vars (mapcar (lambda (b) (if (consp b) (car b) b)) bindings))
         (inits (mapcar (lambda (b) (if (consp b) (car (cdr b)) nil)) bindings))
         (loop-vars (mapcar (lambda (v) (make-symbol (symbol-name v))) vars))
         (again (make-symbol "again"))
         (result (make-symbol "result")))
    `(cl-labels ((,name ,loop-vars
                   (let ((,again t) (,result nil))
                     (while ,again
                       (setq ,again nil)
                       (setq ,result
                             (let ,(cl-mapcar #'list vars loop-vars)
                               ,@(edom--named-let-tail name loop-vars again body))))
                     ,result)))
       (,name ,@inits))))

;;;; Lists ("Lists", "Property Lists").
(defun drop (n list) (nthcdr n list))
(defun list-of-strings-p (object)
  (and (listp object) (proper-list-p object) (not (memq nil (mapcar #'stringp object)))))
(defun plistp (object)
  (let ((len (proper-list-p object)))
    (and len (zerop (% len 2)))))
(defun merge-ordered-lists (lists &optional error-function)
  "Merge LISTS keeping each one's order (C3 linearization, as `cl-defmethod' uses)."
  (let ((result nil)
        (lists (remq nil (copy-sequence lists))))
    (while lists
      (let ((next nil) (tail lists))
        (while (and tail (not next))
          (let ((candidate (car (car tail))))
            (unless (seq-some (lambda (l) (memq candidate (cdr l))) lists)
              (setq next candidate)))
          (setq tail (cdr tail)))
        (unless next
          (setq next (if error-function (funcall error-function lists) (car (car lists)))))
        (push next result)
        (setq lists (remq nil (mapcar (lambda (l) (if (eq (car l) next) (cdr l) l)) lists)))))
    (nreverse result)))

;;;; Functions ("Function Names", "Defining Functions", "Declare Form").
(defvar edom--advertised (make-hash-table :test 'eq :weakness 'key))
(defun set-advertised-calling-convention (function signature _when)
  (puthash (indirect-function function) signature edom--advertised))
(defun get-advertised-calling-convention (function)
  "FUNCTION's advertised argument list, or t."
  (gethash (indirect-function function) edom--advertised t))
(defun car-less-than-car (a b) (< (car a) (car b)))
(defun function-alias-p (func &optional _noerror)
  "The chain of function aliases FUNC goes through: the symbols after FUNC."
  (let ((chain nil))
    (while (and (symbolp func) func (fboundp func)
                (symbolp (symbol-function func)) (symbol-function func))
      (setq func (symbol-function func))
      (push func chain))
    (nreverse chain)))

;;;; Strings ("Creating Strings", "Modifying Strings").
(defun string-limit (string length &optional end coding-system)
  "The first LENGTH characters of STRING (the last, with END); with CODING-SYSTEM, the
longest encoded part of at most LENGTH bytes that does not split a character."
  (when (< length 0) (signal 'wrong-type-argument (list 'wholenump length)))
  (if coding-system
      (let ((result "") (bom (if (eq coding-system 'utf-8-with-signature) "\357\273\277" ""))
            (chars (append string nil)))
        (when end (setq chars (nreverse chars)))
        (setq coding-system (if (eq coding-system 'utf-8-with-signature) 'utf-8 coding-system))
        (if (< length (length bom))
            ""
          (let ((budget (- length (length bom))) (parts nil) (done nil))
            (while (and chars (not done))
              (let ((bytes (encode-coding-string (string (car chars)) coding-system)))
                (if (> (length bytes) budget) (setq done t)
                  (setq budget (- budget (length bytes)))
                  (push bytes parts)
                  (setq chars (cdr chars)))))
            (setq result (apply #'concat (if end parts (nreverse parts))))
            (if end (concat result bom) (concat bom result)))))
    (if (>= length (length string)) string
      (if end (substring string (- (length string) length)) (substring string 0 length)))))

(defun string-fill (string length)
  "STRING with each paragraph filled to LENGTH columns, breaking lines at spaces."
  (mapconcat
   (lambda (paragraph)
     (let ((lines nil) (line nil))
       (dolist (word (split-string paragraph "[ \t\n]+" t))
         (if (and line (> (+ (length line) 1 (length word)) length))
             (progn (push line lines) (setq line word))
           (setq line (if line (concat line " " word) word))))
       (when line (push line lines))
       (mapconcat #'identity (nreverse lines) "\n")))
   (split-string string "\n[ \t\n]*\n")
   "\n\n"))

(defun string-truncate-left (string length)
  "STRING if it is at most LENGTH characters long; else \"...\" and as much of STRING's
end as fits in LENGTH with it, but always at least its last character."
  (let ((size (length string)))
    (if (<= size length)
        string
      (let ((kept (max 1 (- length 3))))
        (concat "..." (substring string (- size kept)))))))

(defalias 'string-split #'split-string)
(defalias 'int-to-string #'number-to-string)

;;;; Macros ("Macros"; macroexp.el's documented helpers).
(defun macroexp-file-name ()
  "The file the code being expanded comes from, or nil."
  (or load-file-name nil))
(defun macroexp-quote (v)
  "A form whose value is V: V itself when it evaluates to itself."
  (if (or (memq v '(nil t)) (keywordp v) (numberp v) (stringp v)) v (list 'quote v)))
(defun macroexp-parse-body (body)
  "(DECLARATIONS . FORMS): BODY's leading docstring, `declare', `interactive' and
:documentation forms, and the rest."
  (let ((decls nil))
    (while (and (cdr body)
                (let ((e (car body)))
                  (or (stringp e)
                      (memq (car-safe e) '(:documentation declare interactive cl-declare)))))
      (push (car body) decls)
      (setq body (cdr body)))
    (cons (nreverse decls) body)))
(defun macroexp-warn-and-return (_msg form &optional _category _compile-only _arg) form)
(defun macroexp-progn (exps) (if (cdr exps) (cons 'progn exps) (car exps)))
(defun macroexp-unprogn (exp) (if (eq (car-safe exp) 'progn) (or (cdr exp) '(nil)) (list exp)))
(defun macroexp-const-p (exp)
  (or (and (not (symbolp exp)) (not (consp exp)))
      (memq exp '(nil t)) (keywordp exp)
      (eq (car-safe exp) 'quote) (eq (car-safe exp) 'function)))
(defun macroexp-copyable-p (exp) (or (symbolp exp) (macroexp-const-p exp)))
(defmacro macroexp-let2 (test sym exp &rest body)
  (let ((expsym (make-symbol "exp")) (bodysym (make-symbol "body")))
    `(let* ((,expsym ,exp)
            (,sym (if (macroexp-copyable-p ,expsym) ,expsym (make-symbol ,(symbol-name sym))))
            (,bodysym ,(macroexp-progn body)))
       (if (eq ,sym ,expsym) ,bodysym
         (list 'let (list (list ,sym ,expsym)) ,bodysym)))))
(defmacro macroexp-let2* (test bindings &rest body)
  (if (null bindings) (macroexp-progn body)
    (let ((b (car bindings)))
      (if (symbolp b) (setq b (list b b)))
      `(macroexp-let2 ,test ,(car b) ,(car (cdr b))
         (macroexp-let2* ,test ,(cdr bindings) ,@body)))))

;;;; cl-lib ("Macro Bindings", "Property Lists", "Numbers", "Type Predicates").
(defmacro cl-with-gensyms (names &rest body)
  "Bind each of NAMES to an uninterned symbol of its name around BODY."
  `(let ,(mapcar (lambda (n) `(,n (make-symbol ,(symbol-name n)))) names) ,@body))

(defmacro cl-once-only (names &rest body)
  "Make each of NAMES, a variable holding a form, hold a symbol bound to the form's value
once, in the code BODY returns."
  (let* ((names (mapcar (lambda (n) (if (consp n) n (list n n))) names))
         (gensyms (mapcar (lambda (_) (make-symbol "once")) names)))
    `(let ,(mapcar (lambda (g) `(,g (make-symbol "x"))) gensyms)
       (list 'let (list ,@(cl-mapcar (lambda (g n) `(list ,g ,(car (cdr n)))) gensyms names))
             (let ,(cl-mapcar (lambda (n g) (list (car n) g)) names gensyms)
               ,@body)))))

(defun cl-get (symbol propname &optional default)
  (let ((p (plist-member (symbol-plist symbol) propname)))
    (if p (car (cdr p)) default)))
(defun cl-remprop (symbol propname)
  (let ((plist (symbol-plist symbol)))
    (if (and plist (eq (car plist) propname))
        (progn (setplist symbol (cdr (cdr plist))) t)
      (let ((found nil))
        (while (and (cdr (cdr plist)) (not found))
          (if (eq (car (cdr (cdr plist))) propname)
              (progn (setcdr (cdr plist) (cdr (cdr (cdr (cdr plist))))) (setq found t))
            (setq plist (cdr (cdr plist)))))
        found))))

(defun cl-nth-value (n expression) (nth n expression))
(defun cl-endp (x)
  (cond ((null x) t) ((consp x) nil) (t (signal 'wrong-type-argument (list 'listp x)))))

(defun cl-digit-char-p (char &optional radix)
  "The weight of CHAR as a digit in RADIX (default 10), or nil."
  (let ((radix (or radix 10))
        (n (cond ((and (>= char ?0) (<= char ?9)) (- char ?0))
                 ((and (>= char ?a) (<= char ?z)) (+ 10 (- char ?a)))
                 ((and (>= char ?A) (<= char ?Z)) (+ 10 (- char ?A))))))
    (unless (and (integerp radix) (<= 2 radix 36))
      (signal 'args-out-of-range (list radix '(2 36))))
    (and n (< n radix) n)))

(cl-defun cl-parse-integer (string &key start end radix junk-allowed)
  "The integer STRING (from START to END) denotes in RADIX, as the cl-lib manual describes."
  (let* ((start (or start 0))
         (end (or end (length string)))
         (radix (or radix 10))
         (i start) (sign 1) (sum nil))
    (while (and (< i end) (memq (aref string i) '(?\s ?\t ?\n))) (setq i (1+ i)))
    (when (and (< i end) (memq (aref string i) '(?+ ?-)))
      (when (eq (aref string i) ?-) (setq sign -1))
      (setq i (1+ i)))
    (let (d)
      (while (and (< i end) (setq d (cl-digit-char-p (aref string i) radix)))
        (setq sum (+ (* (or sum 0) radix) d) i (1+ i))))
    (while (and (< i end) (memq (aref string i) '(?\s ?\t ?\n))) (setq i (1+ i)))
    (cond ((and junk-allowed (null sum)) nil)
          (junk-allowed (* sign sum))
          ((or (null sum) (/= i end))
           (error "Not an integer string: `%s'" string))
          (t (* sign sum)))))

(defmacro cl-deftype (name arglist &rest body)
  "Define NAME as a type for `cl-typep': BODY returns its expansion, a type.
Optional arguments without a default default to `*'."
  (let ((mode nil))
    (setq arglist (mapcar (lambda (a)
                            (cond ((memq a '(&optional &rest &key &aux)) (setq mode a) a)
                                  ((and (memq mode '(&optional &key)) (symbolp a)) (list a ''*))
                                  (t a)))
                          arglist)))
  `(progn (put ',name 'cl-deftype-handler (cl-function (lambda ,arglist ,@body)))
          ',name))

(defmacro cl-the (type form)
  "FORM's value, which must be of TYPE."
  (let ((v (make-symbol "v")))
    `(let ((,v ,form)) (cl-check-type ,v ,type) ,v)))

(defvar cl-old-struct-compat-mode nil)

;; cl-symbol-macrolet ("Macro Bindings"): each NAME in BODY stands for its EXPANSION, and
;; setting it sets the expansion's place. Done by walking BODY after macro expansion.
(defun edom--symbol-macro-subst (form alist)
  (cond
   ((and (symbolp form) form (assq form alist)) (cdr (assq form alist)))
   ((not (consp form)) form)
   ((memq (car form) '(quote function))
    (if (eq (car-safe (car (cdr form))) 'lambda)
        (list (car form) (edom--symbol-macro-subst (car (cdr form)) alist))
      form))
   ((eq (car form) 'setq)
    (let ((pairs (cdr form)) (out nil))
      (while pairs
        (let ((var (car pairs)) (val (edom--symbol-macro-subst (car (cdr pairs)) alist)))
          (push (if (assq var alist) `(setf ,(cdr (assq var alist)) ,val) `(setq ,var ,val))
                out))
        (setq pairs (cdr (cdr pairs))))
      (if (cdr out) (cons 'progn (nreverse out)) (car out))))
   ((memq (car form) '(let let*))
    ;; A variable the let binds hides the symbol macro of its name.
    (let* ((bindings (nth 1 form))
           (names (mapcar (lambda (b) (if (consp b) (car b) b)) bindings))
           (inner (seq-remove (lambda (e) (memq (car e) names)) alist))
           (new-bindings
            (let ((acc alist))
              (mapcar (lambda (b)
                        (prog1
                            (if (consp b)
                                (list (car b) (edom--symbol-macro-subst
                                               (car (cdr b)) (if (eq (car form) 'let*) acc alist)))
                              b)
                          (setq acc (seq-remove (lambda (e) (eq (car e) (if (consp b) (car b) b)))
                                                acc))))
                      bindings))))
      `(,(car form) ,new-bindings ,@(mapcar (lambda (f) (edom--symbol-macro-subst f inner))
                                            (nthcdr 2 form)))))
   ((eq (car form) 'lambda)
    (let* ((names (seq-remove (lambda (a) (memq a '(&optional &rest))) (nth 1 form)))
           (inner (seq-remove (lambda (e) (memq (car e) names)) alist)))
      `(lambda ,(nth 1 form) ,@(mapcar (lambda (f) (edom--symbol-macro-subst f inner))
                                       (nthcdr 2 form)))))
   ((eq (car form) 'cond)
    (cons 'cond (mapcar (lambda (c) (mapcar (lambda (f) (edom--symbol-macro-subst f alist)) c))
                        (cdr form))))
   ((eq (car form) 'condition-case)
    `(condition-case ,(nth 1 form) ,(edom--symbol-macro-subst (nth 2 form) alist)
       ,@(mapcar (lambda (h) (cons (car h) (mapcar (lambda (f) (edom--symbol-macro-subst f alist))
                                                   (cdr h))))
                 (nthcdr 3 form))))
   (t (cons (car form) (mapcar (lambda (f) (edom--symbol-macro-subst f alist)) (cdr form))))))

(defmacro cl-symbol-macrolet (bindings &rest body)
  (let ((alist (mapcar (lambda (b) (cons (car b) (car (cdr b)))) bindings)))
    (edom--symbol-macro-subst (macroexpand-all (macroexp-progn body)) alist)))

;;;; Advice ("Advising Functions"). An advised symbol's function is a wrapper built from
;;;; its original definition and its pieces of advice, outermost first, kept on its plist.
(defun edom--advice-combine (how function inner props)
  (let ((f
         (pcase how
           (:around (lambda (&rest r) (apply function inner r)))
           (:before (lambda (&rest r) (apply function r) (apply inner r)))
           (:after (lambda (&rest r) (prog1 (apply inner r) (apply function r))))
           (:override (lambda (&rest r) (apply function r)))
           (:after-until (lambda (&rest r) (or (apply inner r) (apply function r))))
           (:after-while (lambda (&rest r) (and (apply inner r) (apply function r))))
           (:before-until (lambda (&rest r) (or (apply function r) (apply inner r))))
           (:before-while (lambda (&rest r) (and (apply function r) (apply inner r))))
           (:filter-args (lambda (&rest r) (apply inner (funcall function r))))
           (:filter-return (lambda (&rest r) (funcall function (apply inner r))))
           (_ (error "Unknown add-function location: %S" how)))))
    (puthash f (list how function inner props) edom--advice-wrappers)
    f))

(defvar edom--advice-wrappers (make-hash-table :test 'eq :weakness 'key)
  "Wrapper -> (HOW FUNCTION INNER PROPS), for `remove-function' and `advice-member-p'.")

(defun edom--advice-matches (advice function)
  (or (equal (car (cdr advice)) function)
      (let ((name (cdr (assq 'name (nth 3 advice)))))
        (and name (equal name function)))))

(defun edom--advice-depth (advice)
  (or (cdr (assq 'depth (nth 3 advice))) 0))

(defun edom--advice-rebuild (symbol)
  (let* ((original (get symbol 'edom--advice-original))
         (macro (eq (car-safe original) 'macro))
         (f (if macro (cdr original) original)))
    ;; Innermost first: the deepest, and among equals the oldest.
    (dolist (a (sort (reverse (get symbol 'edom--advice))
                     (lambda (x y) (> (edom--advice-depth x) (edom--advice-depth y)))))
      (setq f (edom--advice-combine (car a) (car (cdr a)) f (nth 3 a))))
    (fset symbol (if macro (cons 'macro f) f))))

(defun advice-add (symbol how function &optional props)
  "Add FUNCTION as HOW advice to SYMBOL's function, or to the function it later gets.
A name Elisp does not define is the registry's: its advice goes to the core."
  (unless (and (not (get symbol 'edom--advice))
               (edom--registry-advise symbol how function props))
    (edom--advice-add-here symbol how function props))
  nil)

(defun edom--advice-add-here (symbol how function props)
  (unless (get symbol 'edom--advice)
    (put symbol 'edom--advice-original (and (fboundp symbol) (symbol-function symbol))))
  (unless (seq-some (lambda (a) (edom--advice-matches a function)) (get symbol 'edom--advice))
    (put symbol 'edom--advice
         (cons (list how function nil props) (get symbol 'edom--advice))))
  (edom--advice-rebuild symbol)
  nil)

(defun advice-remove (symbol function)
  "Remove FUNCTION (or the advice named FUNCTION) from SYMBOL."
  (edom--registry-unadvise symbol function)
  (when (get symbol 'edom--advice)
    (put symbol 'edom--advice
         (seq-remove (lambda (a) (edom--advice-matches a function)) (get symbol 'edom--advice)))
    (if (get symbol 'edom--advice)
        (edom--advice-rebuild symbol)
      (fset symbol (get symbol 'edom--advice-original))
      (put symbol 'edom--advice-original nil)))
  nil)

(defun advice-member-p (advice symbol)
  (or (edom--registry-advice-member-p advice symbol)
      (and (seq-some (lambda (a) (edom--advice-matches a advice)) (get symbol 'edom--advice)) t)))

(defun advice-mapc (f symbol)
  (dolist (a (get symbol 'edom--advice))
    (funcall f (car (cdr a)) (nth 3 a))))

(defmacro define-advice (symbol args &rest body)
  "Define (when NAME is given, as SYMBOL@NAME) and add a piece of advice:
\(define-advice SYMBOL (HOW LAMBDA-LIST &optional NAME DEPTH) BODY...)."
  (let* ((how (car args))
         (params (car (cdr args)))
         (label (nth 2 args))
         (properties (let ((depth (nth 3 args))) (and depth (list (cons 'depth depth)))))
         (target (list 'quote symbol)))
    (if (null label)
        (list 'advice-add target how (cons 'lambda (cons params body))
              (list 'quote properties))
      (let ((fn (intern (concat (symbol-name symbol) "@" (format "%s" label)))))
        (list 'prog1 (cons 'defun (cons fn (cons params body)))
              (list 'advice-add target how (list 'function fn) (list 'quote properties)))))))

(defmacro add-function (how place function &optional props)
  "Add FUNCTION as HOW advice to the function held in PLACE."
  (let ((place (if (memq (car-safe place) '(local var)) (car (cdr place)) place)))
    `(setf ,place (edom--advice-combine ,how ,function ,place ,props))))

(defun edom--remove-function (f function)
  (let ((entry (gethash f edom--advice-wrappers)))
    (cond ((null entry) f)
          ((edom--advice-matches entry function) (nth 2 entry))
          (t (edom--advice-combine (nth 0 entry) (nth 1 entry)
                                   (edom--remove-function (nth 2 entry) function)
                                   (nth 3 entry))))))

(defmacro remove-function (place function)
  (let ((place (if (memq (car-safe place) '(local var)) (car (cdr place)) place)))
    `(setf ,place (edom--remove-function ,place ,function))))

(defun advice-function-member-p (advice function-def)
  (let ((entry (gethash function-def edom--advice-wrappers)) (found nil))
    (while (and entry (not found))
      (if (edom--advice-matches entry advice) (setq found t)
        (setq entry (gethash (nth 2 entry) edom--advice-wrappers))))
    found))

;;;; Symbols ("Creating Symbols").
(defvar gensym-counter 0)
(defvar cl--gensym-counter 0)
(defun gensym (&optional prefix)
  "A new uninterned symbol named PREFIX (default \"g\") and `gensym-counter'."
  (prog1 (make-symbol (format "%s%d" (or prefix "g") gensym-counter))
    (setq gensym-counter (1+ gensym-counter))))
(defun cl-gensym (&optional prefix)
  (prog1 (make-symbol (format "%s%d" (or prefix "G") cl--gensym-counter))
    (setq cl--gensym-counter (1+ cl--gensym-counter))))

(defun byte-compile (form)
  "elisp-lite has no byte code: a function stays as it is, a lambda form is evaluated."
  (cond ((and (symbolp form) (fboundp form)) (symbol-function form))
        ((eq (car-safe form) 'lambda) (eval form t))
        (t form)))

;;;; More of cl-lib ("Mapping over Sequences", "Random Numbers", "Lists").
(defun cl-mapl (function list &rest lists)
  (let ((ls (cons list lists)))
    (while (not (memq nil ls))
      (apply function ls)
      (setq ls (mapcar #'cdr ls))))
  list)
(defun cl-maplist (function list &rest lists)
  (let ((ls (cons list lists)) (out nil))
    (while (not (memq nil ls))
      (push (apply function ls) out)
      (setq ls (mapcar #'cdr ls)))
    (nreverse out)))
(defun cl-mapcon (function list &rest lists)
  (apply #'nconc (apply #'cl-maplist function list lists)))
(defun cl-map (type function seq &rest seqs)
  (let ((r (apply #'cl-mapcar function seq seqs)))
    (and type (cl-coerce r type))))
(defun cl-make-random-state (&optional state)
  (if (vectorp state) (copy-sequence state) (vector 'cl--random-state-tag -1 30 (random))))
(defun cl-random-state-p (x) (and (vectorp x) (eq (aref x 0) 'cl--random-state-tag)))
(defun cl-random (lim &optional _state) (random lim))
(cl-defun cl-replace (seq1 seq2 &key (start1 0) end1 (start2 0) end2)
  (let* ((end1 (or end1 (length seq1))) (end2 (or end2 (length seq2)))
         (n (min (- end1 start1) (- end2 start2)))
         (items (append (cl-subseq seq2 start2 (+ start2 n)) nil))
         (i start1))
    (if (listp seq1)
        (let ((tail (nthcdr start1 seq1)))
          (dolist (x items) (setcar tail x) (setq tail (cdr tail))))
      (dolist (x items) (aset seq1 i x) (setq i (1+ i))))
    seq1))
(dolist (name '(caar cadr cdar cddr caaar caadr cadar caddr cdaar cdadr cddar cdddr
                caaaar caaadr caadar caaddr cadaar cadadr caddar cadddr
                cdaaar cdaadr cdadar cdaddr cddaar cddadr cdddar cddddr))
  (let ((path (reverse (append (substring (symbol-name name) 1 -1) nil))))
    (unless (fboundp name)
      (defalias name (lambda (x) (dolist (c path) (setq x (if (eq c ?a) (car x) (cdr x)))) x)))
    (defalias (intern (concat "cl-" (symbol-name name))) name)))

;;;; Decoded times ("Time Conversion"); time-date's arithmetic on them.
(cl-defstruct (decoded-time (:constructor nil) (:copier nil) (:type list))
  (second nil) (minute nil) (hour nil) (day nil) (month nil) (year nil)
  (weekday nil) (dst -1) (zone nil))

(defun make-decoded-time (&rest fields)
  "A decoded time from the keyword FIELDS :second, :minute, :hour, :day, :month, :year,
:dst and :zone. Fields not given are nil, except :dst, which is -1 (not known)."
  (let ((field (lambda (key) (plist-get fields key))))
    (list (funcall field :second) (funcall field :minute) (funcall field :hour)
          (funcall field :day) (funcall field :month) (funcall field :year)
          nil
          (if (plist-member fields :dst) (plist-get fields :dst) -1)
          (funcall field :zone))))

(defun decoded-time-period (time)
  "The length of the period TIME (a decoded time) stands for, in seconds."
  (let ((s (or (decoded-time-second time) 0)))
    (+ (if (consp s) (/ (float (car s)) (cdr s)) s)
       (* 60 (or (decoded-time-minute time) 0))
       (* 3600 (or (decoded-time-hour time) 0))
       (* 86400 (or (decoded-time-day time) 0))
       ;; A month counts as 30 days and a year as 365.
       (* 2592000 (or (decoded-time-month time) 0))
       (* 31536000 (or (decoded-time-year time) 0)))))

(defun decoded-time-add (time delta)
  "TIME (decoded) plus DELTA (decoded, its nil fields zero): years and months first, the
day clamped to the month's length, then days and the rest."
  (let* ((time (copy-sequence time))
         (year (+ (decoded-time-year time) (or (decoded-time-year delta) 0)))
         (month (+ (decoded-time-month time) (or (decoded-time-month delta) 0))))
    (setq year (+ year (floor (1- month) 12)) month (1+ (mod (1- month) 12)))
    (setf (decoded-time-year time) year (decoded-time-month time) month
          (decoded-time-day time) (min (decoded-time-day time) (date-days-in-month year month)))
    (let ((secs (+ (* 86400 (or (decoded-time-day delta) 0))
                   (* 3600 (or (decoded-time-hour delta) 0))
                   (* 60 (or (decoded-time-minute delta) 0))
                   (or (decoded-time-second delta) 0))))
      (if (zerop secs) time
        (let ((new (decode-time (time-add (encode-time time) secs) (decoded-time-zone time))))
          (setf (decoded-time-dst new) (decoded-time-dst time))
          new)))))

;;;; Files ("Writing to Files").
(defmacro with-temp-file (file &rest body)
  "Run BODY in a new buffer, then write its contents to FILE."
  (let ((f (make-symbol "file")))
    `(let ((,f ,file))
       (with-temp-buffer
         (prog1 (progn ,@body)
           (write-region nil nil ,f nil 0))))))

;;;; Pretty printing ("Output Functions").
(defun pp-to-string (object &optional _pp-function)
  (concat (prin1-to-string object) "\n"))
(defun pp (object &optional stream)
  (princ (pp-to-string object) stream))

;;;; Buffers ("Creating Buffer-Local").
(defun readablep (object)
  "Non-nil if OBJECT prints as something `read' reads back to an equal object."
  (condition-case nil
      (equal (car (read-from-string (prin1-to-string object))) object)
    (error nil)))

;;; subr.el ends here

;;;; let-alist ("Association Lists").
(defun edom--let-alist-dots (form)
  "The symbols .KEY and .KEY.SUBKEY used in FORM, outside quotes and nested `let-alist'
bodies."
  (cond ((and (symbolp form) form (string-match-p "\\`\\.[^.]" (symbol-name form))) (list form))
        ((not (consp form)) nil)
        ((eq (car form) 'quote) nil)
        ((eq (car form) 'let-alist) (edom--let-alist-dots (car (cdr form))))
        (t (let (out)
             (while (consp form)
               (setq out (append (edom--let-alist-dots (car form)) out))
               (setq form (cdr form)))
             (append (edom--let-alist-dots form) out)))))
(defun edom--let-alist-access (dotted var)
  (let ((form var))
    (dolist (key (split-string (substring (symbol-name dotted) 1) "\\." t))
      (setq form `(cdr (assq ',(intern key) ,form))))
    form))
(defmacro let-alist (alist &rest body)
  "Run BODY with each symbol .KEY in it bound to (cdr (assq 'KEY ALIST)); .KEY.SUB looks
up SUB in the value of .KEY."
  (let ((var (make-symbol "alist")))
    `(let ((,var ,alist))
       (let ,(mapcar (lambda (s) (list s (edom--let-alist-access s var)))
                     (delete-dups (edom--let-alist-dots body)))
         ,@body))))

;;;; Packages ("Packaging Basics").
(defun package-get-version ()
  "The version in the header of the file being loaded (its Package-Version: or Version:)."
  (let ((file (macroexp-file-name)))
    (when (and file (file-readable-p file))
      (with-temp-buffer
        (insert-file-contents file)
        (goto-char (point-min))
        (or (and (re-search-forward "^;+ *Package-Version: *\\([^ \t\n]+\\)" nil t)
                 (match-string-no-properties 1))
            (progn (goto-char (point-min))
                   (and (re-search-forward "^;+ *Version: *\\([^ \t\n]+\\)" nil t)
                        (match-string-no-properties 1))))))))
