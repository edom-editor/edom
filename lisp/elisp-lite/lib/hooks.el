;;; hooks.el --- hooks for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual, "Hooks" ("Running Hooks", "Setting
;; Hooks"). A hook variable holds a function or a list of functions; a buffer-local value
;; may contain `t', which stands for the hook's default value at that place. A function
;; added with a DEPTH keeps it, so that later additions are ordered against it. A hook the
;; core runs (`after-save-hook', a package's) gets the function there too, while a core is
;; connected (decision 0186).

(defun edom--hook-as-list (value)
  "VALUE of a hook variable as a list: a single function becomes a list of it."
  (if (and (listp value) (not (memq (car-safe value) '(lambda closure))))
      value
    (list value)))

(defun edom--hook-depth (hook function)
  (if (eq function t) 0
    (let ((e (assoc function (get hook 'edom--hook-depths))))
      (if e (cdr e) 0))))

(defun add-hook (hook function &optional depth local)
  "Add FUNCTION to HOOK's value, unless it is there already (by `equal').
DEPTH orders the functions: a number from -100 to 100, lower ones run first; nil is 0 and
any other non-number 90. Among functions of the same depth a new one goes after the others
when DEPTH is positive, before them otherwise. With LOCAL, add to the buffer-local value,
making it local (holding `t', the global functions) if it is not."
  (or (default-boundp hook) (set-default hook nil))
  (or (boundp hook) (set hook nil))
  (unless (numberp depth) (setq depth (if depth 90 0)))
  (when (and local (not (local-variable-p hook)))
    (set (make-local-variable hook) (list t)))
  (let ((value (edom--hook-as-list (if local (symbol-value hook) (default-value hook)))))
    (unless (member function value)
      (let ((depths (get hook 'edom--hook-depths)))
        (if (= depth 0)
            (when (assoc function depths)
              (put hook 'edom--hook-depths (assoc-delete-all function depths)))
          (put hook 'edom--hook-depths
               (cons (cons function depth) (assoc-delete-all function depths)))))
      (let ((before nil) (rest value))
        ;; Skip the functions that run before FUNCTION.
        (while (and rest (let ((d (edom--hook-depth hook (car rest))))
                           (if (> depth 0) (<= d depth) (< d depth))))
          (push (car rest) before)
          (setq rest (cdr rest)))
        (setq value (nconc (nreverse before) (cons function rest))))
      ;; Who added it: a guarded package's symbol runs as that package (SEC-0105).
      (edom--hook-entry-added hook function))
    (if local (set hook value) (set-default hook value)))
  ;; A hook the core runs hears it there too (decision 0186).
  (unless local (edom--registry-add-hook hook function))
  nil)

(defun remove-hook (hook function &optional local)
  "Remove FUNCTION (compared with `equal') from HOOK's value: its buffer-local value with
LOCAL, else its default value. A local value left holding only `t' is killed."
  (unless local (edom--registry-remove-hook hook function))
  (when (default-boundp hook)
    (let* ((local (and local (local-variable-p hook)))
           (value (if local (symbol-value hook) (default-value hook))))
      (when value
        (edom--hook-entry-removed hook function)
        (let ((new (delete function (copy-sequence (edom--hook-as-list value)))))
          (cond ((and local (equal new '(t))) (kill-local-variable hook))
                (local (set hook new))
                (t (set-default hook new)))))))
  nil)

(defun edom--run-hook (hook wrap &optional as-added)
  "Call WRAP on each function of HOOK in order, the global ones where the local value
holds `t'; stop at the first non-nil value WRAP returns and return it. With AS-ADDED,
WRAP gets each function as the package that added it runs it (`edom--hook-entry')."
  (when (and hook (boundp hook))
    (let ((value (symbol-value hook)))
      (when value
        (catch 'edom--hook-done
          (dolist (f (edom--hook-as-list value))
            (if (eq f t)
                (dolist (g (edom--hook-as-list (default-value hook)))
                  (unless (eq g t)
                    (let ((r (funcall wrap (if as-added (edom--hook-entry hook g) g))))
                      (when r (throw 'edom--hook-done r)))))
              (let ((r (funcall wrap (if as-added (edom--hook-entry hook f) f))))
                (when r (throw 'edom--hook-done r)))))
          nil)))))

(defun run-hooks (&rest hooks)
  "Call the functions of each hook in HOOKS, with no arguments."
  (dolist (hook hooks)
    (edom--run-hook hook (lambda (f) (funcall f) nil) t))
  nil)

(defun run-hook-with-args (hook &rest args)
  "Call each function of HOOK with ARGS; return nil."
  (edom--run-hook hook (lambda (f) (apply f args) nil) t)
  nil)

(defun run-hook-with-args-until-success (hook &rest args)
  "Call each function of HOOK with ARGS until one returns non-nil; return that value."
  (edom--run-hook hook (lambda (f) (apply f args)) t))

(defun run-hook-with-args-until-failure (hook &rest args)
  "Call each function of HOOK with ARGS until one returns nil; then return nil, else t."
  (not (edom--run-hook hook (lambda (f) (not (apply f args))) t)))

(defun run-hook-wrapped (hook wrap-function &rest args)
  "Call (WRAP-FUNCTION FUNCTION ARGS...) for each function of HOOK until one call returns
non-nil; return that value."
  (edom--run-hook hook (lambda (f) (apply wrap-function f args))))
