;;; seq.el --- the rest of seq.el's functions for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual, "Sequence Functions". The common ones are
;; primitives (lists.rkt); these complete the set. Sequences are lists, vectors and
;; strings; a function documented to return "a sequence of the same type" does.

(defun edom--seq-like (list seq)
  (cond ((listp seq) list)
        ((stringp seq) (concat list))
        (t (vconcat list))))

(defmacro seq-doseq (spec &rest body)
  "Loop over a sequence, binding VAR to each element: (seq-doseq (VAR SEQUENCE) BODY...)."
  `(progn (seq-do (lambda (,(car spec)) ,@body) ,(car (cdr spec))) nil))

(defun seq-do-indexed (function sequence)
  (let ((i 0))
    (seq-do (lambda (e) (funcall function e i) (setq i (1+ i))) sequence))
  nil)

(defun seq-map-indexed (function sequence)
  (let ((i -1))
    (seq-map (lambda (e) (setq i (1+ i)) (funcall function e i)) sequence)))

(defun seq-mapcat (function sequence &optional type)
  "The results of FUNCTION on each element of SEQUENCE joined into one sequence of TYPE
\(default a list)."
  (let ((joined nil))
    (seq-doseq (element sequence)
      (setq joined (nconc joined (append (funcall function element) nil))))
    (if (and type (not (eq type 'list))) (seq-into joined type) joined)))

(defun seq-take-while (pred sequence)
  (let ((list (append sequence nil)) (out nil))
    (while (and list (funcall pred (car list)))
      (push (car list) out)
      (setq list (cdr list)))
    (edom--seq-like (nreverse out) sequence)))

(defun seq-drop-while (pred sequence)
  "SEQUENCE without its leading elements that satisfy PRED, as the same type."
  (let ((count 0) (size (seq-length sequence)))
    (while (and (< count size) (funcall pred (seq-elt sequence count)))
      (setq count (1+ count)))
    (seq-drop sequence count)))

(defun seq-remove-at-position (sequence n)
  (let ((list (append sequence nil)))
    (edom--seq-like (append (seq-take list n) (nthcdr (1+ n) list)) sequence)))

(defun seq-keep (function sequence)
  (delq nil (seq-map function sequence)))

(defun seq-contains (sequence elt &optional testfn)
  "Obsolete: the first element of SEQUENCE equal to ELT under TESTFN."
  (let ((same (or testfn #'equal)))
    (seq-find (lambda (candidate) (funcall same elt candidate)) sequence)))

(defun seq-set-equal-p (sequence1 sequence2 &optional testfn)
  (and (seq-every-p (lambda (e) (seq-contains-p sequence2 e testfn)) sequence1)
       (seq-every-p (lambda (e) (seq-contains-p sequence1 e testfn)) sequence2)))

(defun seq-positions (sequence elt &optional testfn)
  (let ((i -1) (out nil))
    (seq-do (lambda (e)
              (setq i (1+ i))
              (when (funcall (or testfn #'equal) e elt) (push i out)))
            sequence)
    (nreverse out)))

(defun seq-partition (sequence n)
  (unless (< n 1)
    (let ((list (append sequence nil)) (out nil))
      (while list
        (push (edom--seq-like (seq-take list n) sequence) out)
        (setq list (nthcdr n list)))
      (nreverse out))))

(defun seq-split (sequence length)
  (when (< length 1) (error "Sub-sequence length must be larger than zero"))
  (seq-partition sequence length))

(defun seq-group-by (function sequence)
  ;; Groups in the order the manual's example gives: built from the last element back.
  (seq-reduce (lambda (acc e)
                (let* ((key (funcall function e))
                       (cell (assoc key acc)))
                  (if cell (setcdr cell (cons e (cdr cell)))
                    (push (list key e) acc))
                  acc))
              (seq-reverse sequence) nil))

(defun seq-mapn (function sequence &rest sequences)
  "Map FUNCTION over the sequences, stopping at the shortest (a circular list is fine)."
  (let ((lists (mapcar (lambda (s) (if (listp s) s (append s nil)))
                       (cons sequence sequences)))
        (out nil))
    (while (not (memq nil lists))
      (push (apply function (mapcar #'car lists)) out)
      (setq lists (mapcar #'cdr lists)))
    (nreverse out)))

(defun seq-union (sequence1 sequence2 &optional testfn)
  (let ((out nil))
    (seq-do (lambda (e) (unless (seq-contains-p out e testfn) (push e out)))
            (append (append sequence1 nil) (append sequence2 nil)))
    (nreverse out)))

(defun seq-intersection (sequence1 sequence2 &optional testfn)
  (seq-reduce (lambda (acc e) (if (seq-contains-p sequence2 e testfn) (cons e acc) acc))
              (seq-reverse sequence1) nil))

(defun seq-difference (sequence1 sequence2 &optional testfn)
  (seq-reduce (lambda (acc e) (if (seq-contains-p sequence2 e testfn) acc (cons e acc)))
              (seq-reverse sequence1) nil))

(defun seq-sort-by (function pred sequence)
  "SEQUENCE sorted by PRED on the keys FUNCTION gives its elements, as the same type."
  (let ((keyed (seq-map (lambda (element) (cons (funcall function element) element))
                        sequence)))
    (edom--seq-like (mapcar #'cdr (sort keyed (lambda (a b) (funcall pred (car a) (car b)))))
                    sequence)))

(defun seq-random-elt (sequence)
  (if (seq-empty-p sequence) (error "Sequence cannot be empty")
    (seq-elt sequence (random (seq-length sequence)))))

(defun seq-into-sequence (sequence)
  (unless (sequencep sequence) (signal 'wrong-type-argument (list 'sequencep sequence)))
  sequence)

(gv-define-setter seq-elt (store sequence n) `(setf (elt ,sequence ,n) ,store))

(defun seq-elt-safe (sequence n)
  (ignore-errors (seq-elt sequence n)))

(defun seq--elt-safe (sequence n)
  (ignore-errors (seq-elt sequence n)))

;; Destructuring: the `seq' pcase pattern, seq-let and seq-setq.
(defun edom--seq-patterns (args)
  (let ((i 0) (out nil))
    (while args
      (if (eq (car args) '&rest)
          (progn
            (push `(app (lambda (s) (seq-drop s ,i)) ,(car (cdr args))) out)
            (setq args nil))
        (push `(app (lambda (s) (seq--elt-safe s ,i)) ,(car args)) out)
        (setq i (1+ i) args (cdr args))))
    (nreverse out)))

(pcase-defmacro seq (&rest patterns)
  "Match a sequence whose elements match PATTERNS; `&rest PAT' matches the remainder."
  `(and (pred seqp) ,@(edom--seq-patterns patterns)))

;; In seq-let and seq-setq a sequence among ARGS destructures that element in turn.
(defun edom--seq-let-pattern (args)
  (cons 'seq (mapcar (lambda (a) (if (seqp a) (edom--seq-let-pattern a) a)) args)))

(defmacro seq-let (args sequence &rest body)
  `(pcase-let ((,(edom--seq-let-pattern args) ,sequence)) ,@body))

(defmacro seq-setq (args sequence)
  `(pcase-setq ,(edom--seq-let-pattern args) ,sequence))

;;; seq.el ends here
