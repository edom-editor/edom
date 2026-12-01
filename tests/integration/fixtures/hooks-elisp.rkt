#lang elisp-lite
;;; Hooks of the registry from Elisp (package model step 8): `add-hook' of a hook the core
;;; runs (the core's, a native package's, the owner's control Lisp's) goes to the core. A
;;; normal hook's functions (`-hook') are called with no arguments, as in Emacs; an abnormal
;;; one's (`-functions') with the hook's arguments.

(defvar el-killed 0)
(defvar el-tallied nil)
(defvar el-pinged nil)

(add-hook 'kill-buffer-hook (lambda () (setq el-killed (1+ el-killed))))
(add-hook 'tally-counted-functions (lambda (_buffer words) (setq el-tallied words)))
(add-hook 'owner-ping-functions (lambda (word) (setq el-pinged word)))

(defun el-hooks-report ()
  "Insert what Elisp's hook functions saw."
  (interactive)
  (insert (format "%d/%s/%s" el-killed el-tallied el-pinged)))
