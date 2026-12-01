;;; ert-x.el --- ERT's extras for elisp-lite  -*- lexical-binding: t -*-

;; Written from the ERT manual ("Helpers for Tests" and the docstrings of ert-x).

(defmacro ert-with-temp-file (name &rest body)
  "Bind NAME to a new temporary file around BODY, then delete it.
Keywords before BODY: :prefix, :suffix, :text, :directory (a directory instead), :buffer
\(a variable bound to a buffer visiting the file)."
  (let ((prefix "emacs-test-") (suffix "") (text nil) (directory nil) (buffer nil))
    (while (keywordp (car body))
      (pcase (car body)
        (:prefix (setq prefix (car (cdr body))))
        (:suffix (setq suffix (car (cdr body))))
        (:text (setq text (car (cdr body))))
        (:directory (setq directory (car (cdr body))))
        (:buffer (setq buffer (car (cdr body)))))
      (setq body (cdr (cdr body))))
    `(let* ((,name (let ((f (make-temp-file ,prefix ,directory ,suffix ,text)))
                     (if ,directory (file-name-as-directory f) f)))
            ,@(when buffer `((,buffer (find-file-noselect ,name)))))
       (unwind-protect (progn ,@body)
         (ignore-errors
           (if (file-directory-p ,name) (delete-directory ,name t) (delete-file ,name)))))))

(defmacro ert-with-temp-directory (name &rest body)
  "Bind NAME to a new temporary directory (its name ends in a slash) around BODY."
  (let ((forms body))
    ;; Its keyword options are those of `ert-with-temp-file'; a directory takes none here.
    (while (keywordp (car forms)) (setq forms (nthcdr 2 forms)))
    `(ert-with-temp-file ,name :directory t ,@forms)))

(defmacro ert-with-message-capture (var &rest body)
  "Bind VAR to a string collecting the messages BODY prints."
  (let ((old (make-symbol "old")))
    `(let ((,var "")
           (,old (symbol-function 'message)))
       (cl-letf (((symbol-function 'message)
                  (lambda (fmt &rest args)
                    (let ((m (and fmt (apply #'format fmt args))))
                      (when m (setq ,var (concat ,var m "\n")))
                      m))))
         ,@body))))

(defmacro ert-with-test-buffer (args &rest body)
  "Run BODY in a fresh buffer, killed afterwards."
  (let ((name (plist-get args :name)))
    `(let ((buf (generate-new-buffer ,(if name `(format "*Test buffer (%s)*" ,name) "*Test buffer*"))))
       (unwind-protect (with-current-buffer buf ,@body)
         (kill-buffer buf)))))

(defmacro ert-resource-directory ()
  "The directory NAME-resources/ beside the test file being loaded."
  `(let ((file (or (macroexp-file-name) buffer-file-name default-directory)))
     (expand-file-name
      (concat (replace-regexp-in-string "-tests?\\.el\\'" "" (file-name-nondirectory file))
              "-resources/")
      (file-name-directory file))))

(defmacro ert-resource-file (file)
  `(expand-file-name ,file (ert-resource-directory)))

(defun ert-equal-including-properties (a b) (equal-including-properties a b))

;;; ert-x.el ends here
