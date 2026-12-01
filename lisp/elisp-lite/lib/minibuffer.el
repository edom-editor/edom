;;; minibuffer.el --- completion tables for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual, "Basic Completion", "Programmed
;; Completion" and "Completion Variables". These are the data side of completion: what a
;; completion style or a library computes from a table. Reading from the minibuffer is
;; edom's (its prompts and pickers), not elisp-lite's.

(defvar completion-ignore-case nil)
(defvar completion-regexp-list nil)
(defvar completion-styles '(basic partial-completion emacs22))
;; Each style: (NAME TRY-FUNCTION ALL-FUNCTION DESCRIPTION). elisp-lite matches by prefix
;; for every style but `substring'; `partial-completion' and `emacs22' are kept by name
;; so that configurations that list them still complete.
(defvar completion-styles-alist
  '((basic completion-basic-try-completion completion-basic-all-completions
           "Candidates that start with the input.")
    (emacs22 completion-emacs21-try-completion completion-emacs21-all-completions
             "Candidates that start with the input; here the same as `emacs21'.")
    (emacs21 completion-emacs21-try-completion completion-emacs21-all-completions
             "Candidates that start with the whole input, text after point included.")
    (partial-completion completion-basic-try-completion completion-basic-all-completions
                        "Prefix matching for now; word-by-word matching is not done here.")
    (substring completion-substring-try-completion completion-substring-all-completions
               "Candidates that contain the input anywhere."))
  "The completion styles there are, by name, with their functions and a description.")
(defvar completion-category-defaults nil)
(defvar completion-category-overrides nil)
(defvar completion-lazy-hilit nil)
(defvar completion-lazy-hilit-fn nil)

(defun edom--completion-candidates (collection)
  "COLLECTION's candidates as (STRING . ELEMENT) pairs."
  (cond
   ((hash-table-p collection)
    (let ((out nil))
      (maphash (lambda (k v) (push (cons (if (symbolp k) (symbol-name k) k) (cons k v)) out))
               collection)
      (nreverse out)))
   ((listp collection)
    (mapcar (lambda (e)
              (let ((key (if (consp e) (car e) e)))
                (cons (if (symbolp key) (symbol-name key) key) e)))
            collection))
   (t (signal 'wrong-type-argument (list 'sequencep collection)))))

(defun edom--completion-match-p (string candidate)
  (and (string-prefix-p string candidate completion-ignore-case)
       (let ((case-fold-search completion-ignore-case))
         (seq-every-p (lambda (re) (string-match-p re candidate)) completion-regexp-list))))

(defun edom--completion-pred (predicate collection element)
  (or (null predicate)
      (if (hash-table-p collection)
          (funcall predicate (car element) (cdr element))
        (funcall predicate element))))

(defun all-completions (string collection &optional predicate)
  "The candidates of COLLECTION that start with STRING and satisfy PREDICATE."
  (if (functionp collection)
      (funcall collection string predicate t)
    (let ((out nil))
      (dolist (c (edom--completion-candidates collection))
        (when (and (edom--completion-match-p string (car c))
                   (edom--completion-pred predicate collection (cdr c)))
          (push (car c) out)))
      (nreverse out))))

(defun try-completion (string collection &optional predicate)
  "The longest common prefix of COLLECTION's matches for STRING; t if STRING is the one
exact match; nil if none."
  (if (functionp collection)
      (funcall collection string predicate nil)
    (let ((matches (all-completions string collection predicate)))
      (cond
       ((null matches) nil)
       ((and (null (cdr matches)) (string= (car matches) string)) t)
       (t (let ((prefix (car matches)))
            (dolist (m (cdr matches))
              (let ((cmp (compare-strings prefix nil nil m nil nil completion-ignore-case)))
                (unless (eq cmp t) (setq prefix (substring prefix 0 (1- (abs cmp)))))))
            (if (and (member string matches) (string= prefix string)
                     (null (cdr (delete-dups (copy-sequence matches)))))
                t
              prefix)))))))

(defun test-completion (string collection &optional predicate)
  "Non-nil if STRING is a complete match in COLLECTION."
  (if (functionp collection)
      (funcall collection string predicate 'lambda)
    (and (seq-some (lambda (c)
                     (and (if completion-ignore-case (string-equal-ignore-case (car c) string)
                            (string= (car c) string))
                          (edom--completion-pred predicate collection (cdr c))))
                   (edom--completion-candidates collection))
         t)))

(defun string-equal-ignore-case (a b) (eq t (compare-strings a nil nil b nil nil t)))

(defun completion-boundaries (string collection pred suffix)
  "(START . END): the part of STRING and SUFFIX the table completes."
  (let ((b (and (functionp collection)
                (funcall collection string pred (cons 'boundaries suffix)))))
    (if (eq (car-safe b) 'boundaries)
        (cons (or (car (cdr b)) 0) (or (cdr (cdr b)) (length suffix)))
      (cons 0 (length suffix)))))

(defun completion-metadata (string table pred)
  (let ((m (and (functionp table) (funcall table string pred 'metadata))))
    (if (eq (car-safe m) 'metadata) m '(metadata))))

(defun completion-metadata-get (metadata prop)
  (let ((v (cdr (assq prop (cdr-safe metadata)))))
    (or v
        (let ((cat (cdr (assq 'category (cdr-safe metadata)))))
          (and cat
               (cdr (assq prop (cdr (assq cat (append completion-category-overrides
                                                      completion-category-defaults))))))))))

(defun complete-with-action (action collection string predicate)
  (if (functionp collection)
      (funcall collection string predicate action)
    (cond ((or (eq action 'metadata) (eq (car-safe action) 'boundaries)) nil)
          ((eq action 'lambda) (test-completion string collection predicate))
          ((eq action t) (all-completions string collection predicate))
          (t (try-completion string collection predicate)))))

(defun completion-table-dynamic (function &optional _switch-buffer)
  "A completion table whose candidates for an input are the list FUNCTION returns when
called with it. It has no boundaries and no metadata."
  (lambda (string pred action)
    (unless (or (eq action 'metadata) (eq (car-safe action) 'boundaries))
      (let ((candidates (funcall function string)))
        (cond ((eq action t) (all-completions string candidates pred))
              ((eq action 'lambda) (test-completion string candidates pred))
              (t (try-completion string candidates pred)))))))

(defun completion-table-with-cache (function &optional ignore-case)
  (let ((last-arg nil) (last-result nil))
    (completion-table-dynamic
     (lambda (arg)
       (if (and last-arg (string-prefix-p last-arg arg ignore-case)) last-result
         (setq last-arg arg last-result (funcall function arg)))))))

(defun completion-table-in-turn (&rest tables)
  "A completion table that asks TABLES one after another and answers with the first
non-nil reply."
  (lambda (input predicate request)
    (let ((remaining tables) (reply nil))
      (while (and remaining (not reply))
        (setq reply (complete-with-action request (pop remaining) input predicate)))
      reply)))

(defun completion-table-merge (&rest tables)
  "A completion table whose candidates are those of all TABLES together."
  (lambda (string pred action)
    (let ((pooled (lambda ()
                    (apply #'append
                           (mapcar (lambda (table) (all-completions string table pred))
                                   tables)))))
      (cond ((eq action t) (funcall pooled))
            ((null action) (try-completion string (funcall pooled)))
            ((eq action 'lambda)
             (and (seq-some (lambda (table) (test-completion string table pred)) tables) t))
            (t nil)))))

(defun completion-emacs21-try-completion (string table pred _point)
  (let ((c (try-completion string table pred)))
    (if (stringp c) (cons c (length c)) c)))
(defun completion-emacs21-all-completions (string table pred _point)
  (all-completions string table pred))
(defalias 'completion-basic-try-completion #'completion-emacs21-try-completion)
(defalias 'completion-basic-all-completions #'completion-emacs21-all-completions)

(defun completion-substring-all-completions (string table pred _point)
  (let ((case-fold-search completion-ignore-case))
    (seq-filter (lambda (c) (string-match-p (regexp-quote string) c))
                (all-completions "" table pred))))
(defun completion-substring-try-completion (string table pred point)
  (let ((all (completion-substring-all-completions string table pred point)))
    (cond ((null all) nil)
          ((and (null (cdr all)) (string= (car all) string)) t)
          ((null (cdr all)) (cons (car all) (length (car all))))
          (t (cons string point)))))

(defun completion-pcm--all-completions (_prefix _pattern table pred)
  (all-completions "" table pred))

(defun completion-lazy-hilit (str)
  (if completion-lazy-hilit-fn (funcall completion-lazy-hilit-fn (copy-sequence str)) str))

(defun minibufferp (&optional _buffer _live) nil)
(defun minibuffer-prompt-end () (point-min))
(defun minibuffer-contents () (buffer-substring (point-min) (point-max)))
(defun minibuffer-contents-no-properties () (buffer-substring-no-properties (point-min) (point-max)))

;; Search helpers completion styles use ("Searching and Case").
(defun isearch-no-upper-case-p (string regexp-flag)
  "Non-nil if STRING has no upper-case letters (outside \\ escapes when REGEXP-FLAG)."
  (let ((case-fold-search nil))
    (not (string-match-p (if regexp-flag "\\(?:^\\|[^\\]\\)\\(?:\\\\\\\\\\)*[[:upper:]]"
                           "[[:upper:]]")
                         string))))
(defun char-fold-to-regexp (string &optional _lax _from _to)
  "A regexp for STRING; without char-fold tables, the string quoted."
  (regexp-quote string))
(defun split-string-and-unquote (string &optional separators)
  "STRING split at SEPARATORS (default whitespace), unquoting \"...\" parts."
  (let ((sep (or separators "\\s-+")) (out nil) (start 0))
    (setq string (string-trim string))
    (while (< start (length string))
      (if (eq (aref string start) ?\")
          (let ((end (string-match "[^\\]\"" string start)))
            (push (read (substring string start (+ 2 (or end (- (length string) 2))))) out)
            (setq start (+ 2 (or end (length string)))))
        (let ((m (string-match sep string start)))
          (push (substring string start (or m (length string))) out)
          (setq start (if m (match-end 0) (length string)))))
      (when (and (< start (length string)) (eq (string-match sep string start) start))
        (setq start (match-end 0))))
    (nreverse out)))

;; Completion through the styles ("Completion Styles").
(defun completion-all-completions (string table pred point &optional _metadata)
  (seq-some (lambda (style)
              (let ((f (nth 2 (assq style completion-styles-alist))))
                (and f (funcall f string table pred point))))
            completion-styles))
(defun completion-try-completion (string table pred point &optional _metadata)
  (seq-some (lambda (style)
              (let ((f (nth 1 (assq style completion-styles-alist))))
                (and f (funcall f string table pred point))))
            completion-styles))

;; Faces on text ("Changing Properties").
(defun add-face-text-property (start end face &optional appendp object)
  "Add FACE to the `face' property of the text from START to END (in OBJECT, a string or
buffer), in front of the faces already there (behind them with APPENDP)."
  (let ((i start))
    (while (< i end)
      (let* ((next (min end (next-single-property-change i 'face object end)))
             (old (get-text-property i 'face object))
             (new (cond ((null old) face)
                        (appendp (append (if (and (listp old) (not (keywordp (car old)))) old (list old))
                                         (list face)))
                        (t (cons face (if (and (listp old) (not (keywordp (car old)))) old (list old)))))))
        (put-text-property i next 'face new object)
        (setq i next)))))

;;; minibuffer.el ends here
