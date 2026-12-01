;;; struct.el --- cl-defstruct for elisp-lite  -*- lexical-binding: t -*-

;; Written from the cl-lib manual ("Structures") and the Emacs Lisp Reference Manual
;; ("Records"). A structure is a record whose slot 0 is the type's name, or with
;; `(:type list)' or `(:type vector)' a list or vector, tagged with the name when `:named'.
;; What each type is made of is kept on its symbol:
;;   cl-struct-slots    ((SLOT DEFAULT . OPTIONS) ...), the included type's first
;;   cl-struct-type     (record), (vector NAMED) or (list NAMED)
;;   cl-struct-parent   the included type, if any
;;   cl-deftype-satisfies  its predicate, for `cl-typep'

(defun edom--struct-tagged-p (name)
  (let ((type (get name 'cl-struct-type)))
    (or (eq (car type) 'record) (car (cdr type)))))

(defun edom--struct-subtype-p (child name)
  (let ((found nil))
    (while (and child (not found))
      (if (eq child name) (setq found t) (setq child (get child 'cl-struct-parent))))
    found))

(defun edom--struct-slot-index (name slot)
  "The index of SLOT in a NAME object, or signal an error."
  (let ((slots (get name 'cl-struct-slots))
        (i (if (edom--struct-tagged-p name) 1 0))
        (found nil))
    (while (and slots (not found))
      (if (eq (car (car slots)) slot) (setq found i)
        (setq i (1+ i) slots (cdr slots))))
    (or found (error "Struct %s has no slot %s" name slot))))

(defun edom--struct-kind (spec)
  (if (memq (car spec) '(list vector)) (car spec) 'record))

(defun edom--defstruct-expand (name-and-opts slots)
  (let* ((name (if (consp name-and-opts) (car name-and-opts) name-and-opts))
         (opts (if (consp name-and-opts) (cdr name-and-opts) nil))
         (conc-name (format "%s-" name))
         (constructors nil) (default-constructor t)
         (copier (intern (format "copy-%s" name)))
         (predicate (intern (format "%s-p" name)))
         (include nil) (include-overrides nil)
         (type nil) (named nil) (offset 0)
         (docstring (and (stringp (car slots)) (car slots))))
    (when docstring (setq slots (cdr slots)))
    (dolist (opt opts)
      (let ((key (if (consp opt) (car opt) opt))
            (args (if (consp opt) (cdr opt) nil)))
        (cond
         ((eq key :conc-name)
          (setq conc-name (if (car args) (format "%s" (car args)) "")))
         ((eq key :constructor)
          (cond ((null args))
                ((null (car args)) (setq default-constructor nil))
                ((cdr args)
                 (push (cons (car args) (cons (car (cdr args)) (cdr (cdr args)))) constructors))
                (t (setq default-constructor nil)
                   (push (list (car args)) constructors))))
         ((eq key :copier) (setq copier (car args)))
         ((eq key :predicate) (setq predicate (car args)))
         ((eq key :include)
          (setq include (car args) include-overrides (cdr args)))
         ((eq key :type) (setq type (car args)))
         ((eq key :named) (setq named t))
         ((eq key :initial-offset) (setq offset (car args))))))
    (when default-constructor
      (push (list (intern (format "make-%s" name))) constructors))
    (let* ((kind (cond ((eq type 'list) 'list) ((eq type 'vector) 'vector) (t 'record)))
           (tagged (or (eq kind 'record) named))
           (own (mapcar (lambda (s) (if (consp s) s (list s nil))) slots))
           (parent-slots
            (when include
              (unless (get include 'cl-struct-slots)
                (unless (get include 'cl-struct-type)
                  (error "%s is not a struct name" include)))
              (mapcar (lambda (s)
                        (let ((o (assq (car s) (mapcar (lambda (x) (if (consp x) x (list x nil)))
                                                       include-overrides))))
                          (if o (cons (car s) (cons (car (cdr o)) (cdr (cdr s)))) s)))
                      (copy-sequence (get include 'cl-struct-slots)))))
           (all (append parent-slots own))
           (forms nil)
           (index 0))
      (push `(put ',name 'cl-struct-slots ',all) forms)
      (push `(put ',name 'cl-struct-type ',(if (eq kind 'record) '(record) (list kind named)))
            forms)
      (push `(put ',name 'cl-struct-parent ',include) forms)
      (when docstring (push `(put ',name 'structure-documentation ,docstring) forms))
      ;; The predicate.
      (when (and predicate tagged)
        (push (cond
               ((eq kind 'record)
                `(defun ,predicate (x)
                   (and (recordp x) (edom--struct-subtype-p (type-of x) ',name) t)))
               ((eq kind 'vector)
                `(defun ,predicate (x)
                   (and (vectorp x) (> (length x) ,offset)
                        (symbolp (aref x ,offset))
                        (edom--struct-subtype-p (aref x ,offset) ',name) t)))
               (t
                `(defun ,predicate (x)
                   (and (consp x) (symbolp (nth ,offset x))
                        (edom--struct-subtype-p (nth ,offset x) ',name) t))))
              forms)
        (push `(put ',name 'cl-deftype-satisfies ',predicate) forms))
      (when (and (eq kind 'record) (not predicate))
        (push `(put ',name 'cl-deftype-satisfies
                    (lambda (x) (and (recordp x) (edom--struct-subtype-p (type-of x) ',name))))
              forms))
      ;; Accessors and their places.
      (setq index (if tagged (1+ offset) offset))
      (dolist (s all)
        (let* ((slot (car s))
               (acc (intern (format "%s%s" conc-name slot)))
               (read-only (plist-get (cdr (cdr s)) :read-only))
               (i index))
          (push (cond
                 ((eq kind 'list) `(defun ,acc (x) (nth ,i x)))
                 ((eq kind 'vector) `(defun ,acc (x) (aref x ,i)))
                 (t `(defun ,acc (x)
                       (or (and (recordp x) (edom--struct-subtype-p (type-of x) ',name))
                           (signal 'wrong-type-argument (list ',name x)))
                       (aref x ,i))))
                forms)
          (push (if read-only
                    `(gv-define-setter ,acc (_val _x) (error "%s is a read-only slot" ',acc))
                  (if (eq kind 'list)
                      `(gv-define-setter ,acc (val x) (list 'setcar (list 'nthcdr ,i x) val))
                    `(gv-define-setter ,acc (val x) (list 'aset x ,i val))))
                forms)
          (setq index (1+ index))))
      ;; Constructors: keyword ones take every slot as &key; a BOA one its own arglist,
      ;; with the slots it does not name, and its &optional/&key slots given no default,
      ;; set from the slot's default.
      (let ((make (lambda (values)
                    (let ((body (append (if tagged (list `',name)) values)))
                      (when (> offset 0)
                        (setq body (append (make-list offset nil) body)))
                      (cond ((eq kind 'list) `(list ,@body))
                            ((eq kind 'vector) `(vector ,@body))
                            (t `(record ,@body)))))))
        (dolist (c constructors)
          (if (null (cdr c))
              (push `(cl-defun ,(car c)
                         (&key ,@(mapcar (lambda (s) (list (car s) (car (cdr s))))
                                                      all))
                       ,(funcall make (mapcar #'car all)))
                    forms)
            (let* ((arglist (car (cdr c)))
                   (doc (car (cdr (cdr c))))
                   (named-args nil) (mode nil) (new-args nil))
              (dolist (a arglist)
                (cond
                 ((memq a '(&optional &rest &key &aux &body &allow-other-keys))
                  (setq mode a) (push a new-args))
                 (t
                  (let ((var (if (consp a) (car a) a)))
                    (when (consp var) (setq var (car (cdr var))))
                    (push var named-args)
                    (push (if (and (symbolp a) (memq mode '(&optional &key))
                                   (assq a all))
                              (list a (car (cdr (assq a all))))
                            a)
                          new-args)))))
              (setq new-args (nreverse new-args))
              (let ((rest (delq nil (mapcar (lambda (s) (unless (memq (car s) named-args)
                                                          (list (car s) (car (cdr s)))))
                                            all))))
                (when rest
                  (setq new-args (append new-args (if (memq '&aux new-args) rest
                                                    (cons '&aux rest))))))
              (push `(cl-defun ,(car c) ,new-args
                       ,@(and (stringp doc) (list doc))
                       ,(funcall make (mapcar #'car all)))
                    forms)))))
      (when copier (push `(defalias ',copier #'copy-sequence) forms))
      `(progn ,@(nreverse forms) ',name))))

(defmacro cl-defstruct (name-and-opts &rest slots)
  (edom--defstruct-expand name-and-opts slots))

(defun cl-struct-slot-info (struct-type)
  "The slots of STRUCT-TYPE as ((SLOT-NAME DEFAULT . OPTIONS) ...), its tag first."
  (unless (get struct-type 'cl-struct-type) (error "%s is not a struct name" struct-type))
  (append (if (edom--struct-tagged-p struct-type) (list (list 'cl-tag-slot)))
          (get struct-type 'cl-struct-slots)))

(defun cl-struct-slot-offset (struct-type slot-name)
  (edom--struct-slot-index struct-type slot-name))

(defun cl-struct-slot-value (struct-type slot-name inst)
  (let ((i (edom--struct-slot-index struct-type slot-name)))
    (if (consp inst) (nth i inst) (aref inst i))))

(gv-define-setter cl-struct-slot-value (val struct-type slot-name inst)
  (let ((i (make-symbol "i")))
    `(let ((,i (edom--struct-slot-index ,struct-type ,slot-name)))
       (if (consp ,inst) (setcar (nthcdr ,i ,inst) ,val) (aset ,inst ,i ,val)))))

(defun cl-struct-sequence-type (struct-type)
  (let ((type (get struct-type 'cl-struct-type)))
    (unless type (error "%s is not a struct name" struct-type))
    (if (eq (car type) 'record) nil (car type))))

(defun cl-struct-p (x) (and (recordp x) (get (type-of x) 'cl-struct-type) t))

(pcase-defmacro cl-struct (type &rest fields)
  "Match a TYPE structure whose FIELDS match: SLOT, or (SLOT PATTERN)."
  `(and (pred (lambda (x) (cl-typep x ',type)))
        ,@(mapcar (lambda (f)
                    (let ((slot (if (consp f) (car f) f))
                          (pat (if (consp f) (car (cdr f)) f)))
                      `(app (lambda (x) (cl-struct-slot-value ',type ',slot x)) ,pat)))
                  fields)))

;;; struct.el ends here
