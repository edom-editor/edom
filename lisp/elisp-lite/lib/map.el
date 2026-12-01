;;; map.el --- map.el for elisp-lite  -*- lexical-binding: t -*-

;; Written from map.el's documented interface (its commentary and docstrings): a map is an
;; alist, a plist (a list whose first element is not a cons), a hash table or an array
;; (keys are indices). Functions that return a new map return an alist unless said.

(define-error 'map-not-inplace "Cannot modify map in-place")
(unless (get 'cl-no-applicable-method 'error-conditions)
  (define-error 'cl-no-applicable-method "No applicable method"))

(defun edom--map-no-method (fn &rest args)
  (signal 'cl-no-applicable-method (cons fn args)))

(defun map--plist-p (list)
  "Non-nil if LIST is a plist rather than an alist."
  (and (consp list) (atom (car list))))

(defun mapp (map)
  (or (listp map) (hash-table-p map) (arrayp map)))

(defun edom--map-plist-member (plist key testfn)
  (let ((found nil))
    (while (and plist (not found))
      (if (funcall (or testfn #'eq) (car plist) key) (setq found plist)
        (setq plist (cdr (cdr plist)))))
    found))

(defun map-elt (map key &optional default testfn)
  "The value of KEY in MAP, or DEFAULT. TESTFN compares keys of a list map."
  (cond
   ((hash-table-p map) (gethash key map default))
   ((arrayp map) (if (and (natnump key) (< key (length map))) (aref map key) default))
   ((map--plist-p map)
    (let ((m (edom--map-plist-member map key testfn)))
      (if m (car (cdr m)) default)))
   (t (alist-get key map default nil (or testfn #'equal)))))

(defun map-contains-key (map key &optional testfn)
  (cond
   ((hash-table-p map)
    (let ((none (make-symbol "none"))) (not (eq (gethash key map none) none))))
   ((arrayp map) (and (natnump key) (< key (length map))))
   ((map--plist-p map) (and (edom--map-plist-member map key testfn) t))
   (t (let ((found nil) (m map))
        (while (and m (not found))
          (when (funcall (or testfn #'equal) (car-safe (car m)) key) (setq found t))
          (setq m (cdr m)))
        found))))

(defun map-put! (map key value &optional testfn)
  "Set KEY to VALUE in MAP in place; signal `map-not-inplace' if MAP cannot grow."
  (cond
   ((hash-table-p map) (puthash key value map))
   ((arrayp map)
    (if (and (natnump key) (< key (length map))) (aset map key value)
      (signal 'args-out-of-range (list map key))))
   ;; A plist grows at its end, in place.
   ((map--plist-p map) (map--plist-put map key value testfn))
   (t (let ((cell (assoc key map (or testfn #'equal))))
        (if cell (setcdr cell value) (signal 'map-not-inplace (list map))))))
  value)

(defun map--plist-member (plist prop &optional predicate)
  "The tail of PLIST whose car is PROP (compared with PREDICATE, default `eq')."
  (let ((tail plist) (found nil))
    (while (and (consp tail) (not found))
      (cond ((funcall (or predicate #'eq) (car tail) prop) (setq found tail))
            ((null (cdr tail)) (setq tail nil))
            ((consp (cdr tail)) (setq tail (cdr (cdr tail))))
            (t (signal 'wrong-type-argument (list 'plistp plist)))))
    (when (and tail (not (consp tail)) (not found))
      (signal 'wrong-type-argument (list 'plistp plist)))
    found))
(defalias 'map--plist-member-1 #'map--plist-member)

(defun map--plist-put (plist prop val &optional predicate)
  "PLIST with PROP set to VAL in place (appended if missing); a new list if PLIST is nil."
  (let ((m (map--plist-member plist prop predicate)))
    (cond ((and m (consp (cdr m))) (setcar (cdr m) val) plist)
          (m (signal 'wrong-type-argument (list 'plistp plist)))
          ((null plist) (list prop val))
          (t (let ((tail plist))
               (while (consp (cdr (cdr tail))) (setq tail (cdr (cdr tail))))
               (unless (and (consp (cdr tail)) (null (cdr (cdr tail))))
                 (signal 'wrong-type-argument (list 'plistp plist)))
               (setcdr (cdr tail) (list prop val))
               plist)))))
(defalias 'map--plist-put-1 #'map--plist-put)

(defun map-insert (map key value)
  "A copy of MAP with KEY set to VALUE."
  (cond
   ((hash-table-p map) (let ((h (copy-hash-table map))) (puthash key value h) h))
   ((arrayp map)
    (if (and (natnump key) (< key (length map)))
        (let ((v (copy-sequence map))) (aset v key value) v)
      (signal 'args-out-of-range (list map key))))
   ((map--plist-p map)
    (let ((copy (copy-sequence map)))
      (if (edom--map-plist-member copy key nil)
          (progn (setcar (cdr (edom--map-plist-member copy key nil)) value) copy)
        (cons key (cons value copy)))))
   (t (cons (cons key value)
            (seq-remove (lambda (p) (equal (car-safe p) key)) map)))))

(defun edom--map-set (map key value testfn)
  "Set KEY to VALUE in MAP, in place when it can be; the map to store back (`setf' of
`map-elt')."
  (cond
   ((null map) (list (cons key value)))
   ((arrayp map) (map-put! map key value testfn) map)
   (t (condition-case nil
          (progn (map-put! map key value testfn) map)
        (map-not-inplace (cons (cons key value) map))))))

(defmacro map-put (map key value &optional testfn)
  "Obsolete: set KEY to VALUE in the map in place MAP; return VALUE."
  (let ((v (make-symbol "v")))
    `(let ((,v ,value)) (setf (map-elt ,map ,key nil ,testfn) ,v) ,v)))

(defun map-delete (map key)
  "Delete KEY from MAP in place, and return MAP (in an array, set its element to nil)."
  (cond
   ((hash-table-p map) (remhash key map) map)
   ((arrayp map) (when (and (natnump key) (< key (length map))) (aset map key nil)) map)
   ((map--plist-p map)
    (let ((head (cons nil map)))
      (let ((p head))
        (while (cdr p)
          (if (equal (car (cdr p)) key)
              (setcdr p (nthcdr 3 p))
            (setq p (cdr (cdr p))))))
      (cdr head)))
   (t (let ((head (cons nil map)))
        (let ((p head))
          (while (cdr p)
            (if (equal (car-safe (car (cdr p))) key)
                (setcdr p (cdr (cdr p)))
              (setq p (cdr p)))))
        (cdr head)))))

(defun map-nested-elt (map keys &optional default)
  (let ((none (make-symbol "none")) (v map))
    (while (and keys (not (eq v none)))
      (setq v (if (mapp v) (map-elt v (car keys) none) none))
      (setq keys (cdr keys)))
    (if (eq v none) default v)))

(defun map-apply (function map)
  "A list of FUNCTION's results on each KEY and VALUE of MAP."
  (cond
   ((hash-table-p map)
    (let ((out nil)) (maphash (lambda (k v) (push (funcall function k v) out)) map)
         (nreverse out)))
   ((arrayp map)
    (let ((i -1)) (mapcar (lambda (v) (setq i (1+ i)) (funcall function i v)) map)))
   ((map--plist-p map)
    (let ((out nil))
      (while map
        (push (funcall function (car map) (car (cdr map))) out)
        (setq map (cdr (cdr map))))
      (nreverse out)))
   (t (mapcar (lambda (p) (funcall function (car p) (cdr p))) map))))

(defun map-do (function map) (map-apply function map) nil)
(defun map-keys (map) (map-apply (lambda (k _) k) map))
(defun map-values (map) (map-apply (lambda (_ v) v) map))
(defun map-pairs (map) (map-apply #'cons map))
(defun map-length (map)
  (cond ((hash-table-p map) (hash-table-count map))
        ((map--plist-p map) (/ (length map) 2))
        (t (length map))))
(defun map-empty-p (map) (zerop (map-length map)))
(defun map-copy (map)
  (cond ((hash-table-p map) (copy-hash-table map))
        ((map--plist-p map) (copy-sequence map))
        ((listp map) (mapcar (lambda (p) (if (consp p) (cons (car p) (cdr p)) p)) map))
        (t (copy-sequence map))))
(defun map-keys-apply (function map) (map-apply (lambda (k _) (funcall function k)) map))
(defun map-values-apply (function map) (map-apply (lambda (_ v) (funcall function v)) map))
(defun map-filter (pred map)
  (delq nil (map-apply (lambda (k v) (and (funcall pred k v) (cons k v))) map)))
(defun map-remove (pred map)
  (map-filter (lambda (k v) (not (funcall pred k v))) map))
(defun map-some (pred map)
  (catch 'map--some
    (map-do (lambda (k v) (let ((r (funcall pred k v))) (when r (throw 'map--some r)))) map)
    nil))
(defun map-every-p (pred map)
  (catch 'map--every
    (map-do (lambda (k v) (unless (funcall pred k v) (throw 'map--every nil))) map)
    t))

(defun map-into (map type)
  "MAP as TYPE: `list' or `alist', `plist', `hash-table' or (hash-table ARGS...)."
  (cond
   ((memq type '(list alist)) (map-pairs map))
   ((eq type 'plist) (apply #'append (map-apply #'list map)))
   ((or (eq type 'hash-table) (eq (car-safe type) 'hash-table))
    (let ((h (apply #'make-hash-table
                    (if (consp type) (cdr type) (list :size (map-length map) :test #'equal)))))
      ;; The first of a key's pairs is its value, as `map-elt' reads it.
      (dolist (p (map-pairs map))
        (unless (map-contains-key h (car p)) (puthash (car p) (cdr p) h)))
      h))
   (t (edom--map-no-method 'map-into map type))))

(defun edom--map-check-type (fn type)
  (unless (or (memq type '(list alist plist hash-table)) (eq (car-safe type) 'hash-table))
    (edom--map-no-method fn type)))

(defun map-merge (type &rest maps)
  "A map of TYPE with the pairs of MAPS, a later map's value winning."
  (edom--map-check-type 'map-merge type)
  (let ((result nil))
    (dolist (m maps)
      (map-do (lambda (k v)
                (setq result (cons (cons k v) (seq-remove (lambda (p) (equal (car p) k)) result))))
              m))
    (map-into (nreverse result) type)))

(defun map-merge-with (type function &rest maps)
  "Like `map-merge', a key in several maps getting FUNCTION of its old and new values."
  (edom--map-check-type 'map-merge-with type)
  (let ((result nil))
    (dolist (m maps)
      (map-do (lambda (k v)
                (let ((cell (assoc k result)))
                  (if cell (setcdr cell (funcall function (cdr cell) v))
                    (setq result (append result (list (cons k v)))))))
              m))
    (map-into result type)))

;; Destructuring: the `map' pcase pattern and map-let.
(defun edom--map-pattern-binding (arg)
  (cond
   ((keywordp arg)
    `(app (lambda (m) (map-elt m ,arg)) ,(intern (substring (symbol-name arg) 1))))
   ((symbolp arg) `(app (lambda (m) (map-elt m ',arg)) ,arg))
   (t `(app (lambda (m) (map-elt m ,(car arg) ,(nth 2 arg))) ,(car (cdr arg))))))

(pcase-defmacro map (&rest args)
  "Match a map whose values for ARGS' keys match: KEY (a symbol, or a keyword whose
variable has no colon), or (KEY PAT [DEFAULT])."
  `(and (pred mapp) ,@(mapcar #'edom--map-pattern-binding args)))

(defmacro map-let (keys map &rest body)
  "Bind KEYS to MAP's values around BODY: SYMBOL or (KEY VAR [DEFAULT])."
  `(pcase-let ((,(cons 'map (mapcar (lambda (k) (if (consp k) k k)) keys)) ,map))
     ,@body))

;; The signatures map.el advertises (manual, "Declare Form").
(set-advertised-calling-convention 'map-elt '(map key &optional default) "27.1")
(set-advertised-calling-convention 'map-put! '(map key value) "27.1")
(set-advertised-calling-convention 'map-contains-key '(map key) "27.1")

;;; map.el ends here
