;;; simple.el --- more of the documented editing library for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual: "Buffer Contents", "Deletion", "The
;; Region", "Search and Replace", "Checksum/Hash", "Progress", "Buffer List", "Major
;; Modes", "Text Quoting Style", "Programmed Completion" and "Function Indirection".

;;;; Text ("Buffer Contents", "Deletion", "Search and Replace").

(defun insert-buffer-substring (buffer &optional start end)
  "Insert the text of BUFFER from START to END (default all of it) at point."
  (insert (with-current-buffer buffer
            (buffer-substring (or start (point-min)) (or end (point-max))))))

(defun insert-buffer-substring-no-properties (buffer &optional start end)
  (insert (with-current-buffer buffer
            (buffer-substring-no-properties (or start (point-min)) (or end (point-max))))))

(defun insert-into-buffer (buffer &optional start end)
  "Copy the current buffer's text from START to END (default all of it) into BUFFER at
its point."
  (let ((text (buffer-substring (or start (point-min)) (or end (point-max)))))
    (with-current-buffer buffer (insert text))))

(defun delete-line ()
  "Delete the current line, its newline included."
  (delete-region (pos-bol) (pos-bol 2)))

(defun replace-string-in-region (string replacement &optional start end)
  "Replace STRING with REPLACEMENT from START to END; return how many, or nil if none.
Point does not move."
  (let ((start (or start (point))) (end (copy-marker (or end (point-max)))) (n 0))
    (save-excursion
      (goto-char start)
      (while (search-forward string end t)
        (delete-region (match-beginning 0) (match-end 0))
        (insert replacement)
        (setq n (1+ n))))
    (set-marker end nil)
    (and (> n 0) n)))

(defun replace-regexp-in-region (regexp replacement &optional start end)
  "Replace matches of REGEXP with REPLACEMENT (as `replace-match' takes it) from START to
END; return how many, or nil if none. Point does not move."
  (let ((start (or start (point))) (end (copy-marker (or end (point-max)))) (n 0))
    (save-excursion
      (goto-char start)
      (while (re-search-forward regexp end t)
        (replace-match replacement t)
        (setq n (1+ n))))
    (set-marker end nil)
    (and (> n 0) n)))

;;;; The region ("The Region").

(defvar region-extract-function
  (lambda (method)
    (cond ((eq method 'bounds) (list (cons (region-beginning) (region-end))))
          ((eq method 'delete-only) (delete-region (region-beginning) (region-end)))
          (method (delete-and-extract-region (region-beginning) (region-end)))
          (t (buffer-substring (region-beginning) (region-end)))))
  "How the region's text is taken: called with nil, `delete-only', `bounds' or another
non-nil value (delete and return it).")

(defun region-bounds ()
  "The region as a list of (START . END) pieces."
  (funcall region-extract-function 'bounds))
(defun region-noncontiguous-p ()
  "Non-nil if the region is in several pieces."
  (let ((bounds (region-bounds))) (and (cdr bounds) t)))
(defun use-region-beginning () (and (use-region-p) (region-beginning)))
(defun use-region-end () (and (use-region-p) (region-end)))

;;;; Hashes ("Checksum/Hash").

(defun edom--hash-text (object start end)
  (cond ((stringp object) (substring object (or start 0) end))
        ((bufferp object)
         (with-current-buffer object
           (buffer-substring-no-properties (or start (point-min)) (or end (point-max)))))
        (t (signal 'wrong-type-argument (list 'buffer-or-string-p object)))))
(defun secure-hash (algorithm object &optional start end binary)
  "The hash by ALGORITHM (see `secure-hash-algorithms') of OBJECT, a string or buffer, from
START to END: a hexadecimal string, or the bytes with BINARY."
  (edom--secure-hash algorithm (edom--hash-text object start end) binary))
(defun md5 (object &optional start end _coding-system _noerror)
  (secure-hash 'md5 object start end))
(defun sha1 (object &optional start end binary)
  (secure-hash 'sha1 object start end binary))
(defun buffer-hash (&optional buffer-or-name)
  "A hash of the text of BUFFER-OR-NAME (default the current buffer)."
  (sha1 (if buffer-or-name (get-buffer buffer-or-name) (current-buffer))))

(defmacro with-buffer-unmodified-if-unchanged (&rest body)
  "Run BODY; if the buffer that was current was unmodified before and its text is the
same after, mark it unmodified again. The value is BODY's."
  (let ((buffer (make-symbol "buffer")) (digest (make-symbol "digest")))
    `(let* ((,buffer (current-buffer))
            (,digest (unless (buffer-modified-p) (buffer-hash))))
       (unwind-protect (progn ,@body)
         (when (and ,digest (buffer-live-p ,buffer)
                    (equal ,digest (buffer-hash ,buffer)))
           (with-current-buffer ,buffer (set-buffer-modified-p nil)))))))

;;;; Progress reporters ("Progress"). A reporter reports with `message'.

(defun make-progress-reporter (message &optional min-value max-value current-value
                                       _min-change _min-time)
  "A progress reporter showing MESSAGE, for values from MIN-VALUE to MAX-VALUE."
  (let ((r (list 'progress-reporter message min-value max-value)))
    (progress-reporter-update r (or current-value min-value))
    r))
(defun progress-reporter-update (reporter &optional value _suffix)
  (let ((message (nth 1 reporter)) (min (nth 2 reporter)) (max (nth 3 reporter)))
    (if (and (numberp value) (numberp min) (numberp max) (> max min))
        (message "%s%d%%" message (/ (* 100 (- value min)) (- max min)))
      (message "%s" message))))
(defun progress-reporter-force-update (reporter &optional value new-message suffix)
  (when new-message (setcar (cdr reporter) new-message))
  (progress-reporter-update reporter value suffix))
(defun progress-reporter-done (reporter)
  (message "%sdone" (nth 1 reporter)))
(defmacro dotimes-with-progress-reporter (spec reporter-or-message &rest body)
  (let ((r (make-symbol "reporter")))
    `(let ((,r (if (stringp ,reporter-or-message)
                   (make-progress-reporter ,reporter-or-message 0 ,(nth 1 spec))
                 ,reporter-or-message)))
       (prog1 (dotimes ,spec ,@body (progress-reporter-update ,r ,(car spec)))
         (progress-reporter-done ,r)))))
(defmacro dolist-with-progress-reporter (spec reporter-or-message &rest body)
  (let ((r (make-symbol "reporter")))
    `(let ((,r (if (stringp ,reporter-or-message)
                   (make-progress-reporter ,reporter-or-message)
                 ,reporter-or-message)))
       (prog1 (dolist ,spec ,@body (progress-reporter-update ,r))
         (progress-reporter-done ,r)))))

;;;; Buffers ("Buffer List", "Buffer-Local Variables", "Major Modes").

(defun buffer-local-boundp (symbol buffer)
  "Non-nil if SYMBOL has a value, local or global, in BUFFER."
  (condition-case nil (progn (buffer-local-value symbol buffer) t)
    (void-variable nil)))

(defun find-buffer (variable value)
  "The first buffer in which VARIABLE's value is `eq' to VALUE, or nil."
  (let ((found nil) (buffers (buffer-list)))
    (while (and buffers (not found))
      (when (and (buffer-local-boundp variable (car buffers))
                 (eq (buffer-local-value variable (car buffers)) value))
        (setq found (car buffers)))
      (setq buffers (cdr buffers)))
    found))

(defun buffer-match-p (condition buffer-or-name &rest args)
  "Non-nil if BUFFER-OR-NAME matches CONDITION: a regexp for its name, a predicate called
with the buffer (and ARGS when it takes them), `(major-mode . MODE)', `(derived-mode .
MODE)', `(not COND)', `(and COND...)', `(or COND...)', or t."
  (let ((buffer (get-buffer buffer-or-name)))
    (when buffer
      (cond ((eq condition t) t)
            ((stringp condition) (string-match-p condition (buffer-name buffer)))
            ((functionp condition)
             (if (eq (cdr (func-arity condition)) 1)
                 (funcall condition buffer)
               (apply condition buffer args)))
            ((eq (car-safe condition) 'major-mode)
             (eq (buffer-local-value 'major-mode buffer) (cdr condition)))
            ((eq (car-safe condition) 'derived-mode)
             (provided-mode-derived-p (buffer-local-value 'major-mode buffer) (cdr condition)))
            ((eq (car-safe condition) 'not)
             (not (apply #'buffer-match-p (cadr condition) buffer args)))
            ((eq (car-safe condition) 'and)
             (seq-every-p (lambda (c) (apply #'buffer-match-p c buffer args)) (cdr condition)))
            ((eq (car-safe condition) 'or)
             (seq-some (lambda (c) (apply #'buffer-match-p c buffer args)) (cdr condition)))
            (t nil)))))

(defun match-buffers (condition &optional buffers &rest args)
  "The buffers of BUFFERS (default all) that match CONDITION, as `buffer-match-p' says."
  (seq-filter (lambda (b) (apply #'buffer-match-p condition b args))
              (or buffers (buffer-list))))

(defvar initial-scratch-message nil)
(defun get-scratch-buffer-create ()
  "The *scratch* buffer, made if there is none."
  (or (get-buffer "*scratch*")
      (with-current-buffer (get-buffer-create "*scratch*")
        (when initial-scratch-message (insert initial-scratch-message))
        (set-buffer-modified-p nil)
        (current-buffer))))

(defvar-local major-mode--suspended nil)
(put 'major-mode--suspended 'permanent-local t)
(defun major-mode-suspend ()
  "Turn off the major mode, as `fundamental-mode' does, remembering it for
`major-mode-restore'."
  (let ((mode (or major-mode--suspended major-mode)))
    (kill-all-local-variables)
    (setq-local major-mode--suspended mode)))
(defun major-mode-restore (&optional avoided-modes)
  "Turn the major mode `major-mode-suspend' turned off on again, unless it is one of
AVOIDED-MODES."
  (if (and major-mode--suspended (not (memq major-mode--suspended avoided-modes)))
      (let ((mode major-mode--suspended))
        (kill-local-variable 'major-mode--suspended)
        (funcall mode))
    (fundamental-mode)))

(defvar trusted-content nil
  "Files and directories whose contents may be run as code, or :all.")
(defvar-local untrusted-content nil
  "Non-nil if the current buffer's content must not be run as code.")
(put 'untrusted-content 'permanent-local t)

;;;; Text quoting ("Text Quoting Style"). elisp-lite's `format-message' leaves quotes as
;; they are, which is the `grave' style; nil therefore means `grave' here.

(defvar text-quoting-style nil)
(defun text-quoting-style ()
  "The style of quotes `format-message' produces: `curve', `straight' or `grave'."
  (cond ((null text-quoting-style) 'grave)
        ((memq text-quoting-style '(curve straight grave)) text-quoting-style)
        (t 'curve)))

;;;; Functions ("Function Indirection").

(defun function-alias-p (func &optional _noerror)
  "The chain of symbols FUNC's definition is an alias of, or nil if it is not one."
  (let ((chain nil))
    (while (and (symbolp func) func (fboundp func) (symbolp (symbol-function func))
                (symbol-function func))
      (setq func (symbol-function func))
      (push func chain))
    (nreverse chain)))

;;;; Features ("Named Features").

(defun require-with-check (feature &optional filename noerror)
  "Like `require', but if FEATURE was provided by a file other than the one `load-path'
gives now, signal an error; with NOERROR `reload', load the file now instead, with any
other non-nil NOERROR, return FEATURE."
  (let ((file (locate-library (or filename (symbol-name feature))))
        (from (car (seq-find (lambda (e) (member (cons 'provide feature) (cdr-safe e)))
                             load-history))))
    (cond ((not (featurep feature)) (require feature filename noerror))
          ((or (null file) (null from) (equal (file-truename file) (file-truename from)))
           feature)
          ((eq noerror 'reload) (load file nil t) feature)
          (noerror feature)
          (t (signal 'error (list (format "Feature `%s' is now provided by a different file %s"
                                          feature file)))))))
