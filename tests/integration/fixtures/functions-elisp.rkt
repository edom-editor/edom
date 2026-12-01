#lang elisp-lite
;;; The registry from Elisp (decision 0184): `symbol-function' and calls of a name no
;;; `defun' defines fall back to the export registry.

(defun fn-elisp-calls-registry ()
  "Insert what the owner's control function and the native tally-count answer."
  (interactive)
  (insert (funcall (symbol-function 'owner-greet) "el"))
  (insert (number-to-string (tally-count)))
  (insert (if (fboundp 'no-such-function-anywhere) "!" ".")))
