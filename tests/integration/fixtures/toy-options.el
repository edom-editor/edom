;;; toy-options.el --- An Elisp library with user options, for the integration tests  -*- lexical-binding: t -*-

;; Version: 0.1

;; Its options are settings of its package (decision 0055).

(defcustom toy-options-loud nil
  "Whether `toy-options-insert' shouts."
  :type 'boolean)

(defcustom toy-options-word 'quiet
  "The word `toy-options-insert' inserts when it does not shout."
  :type '(choice (const quiet) (const hush)))

(defun toy-options-insert ()
  "Insert LOUD, or the word."
  (interactive)
  (insert (if toy-options-loud "LOUD" (symbol-name toy-options-word))))

(provide 'toy-options)
;;; toy-options.el ends here
