;;; snake.el --- snake_case the word before point, with s.el  -*- lexical-binding: t -*-

;; Version: 0.1
;; Package-Requires: ((s "1.13.0"))

;;; Code:

(require 's)

(defcustom snake-upcase nil
  "Whether `snake-case-word' upcases the word too."
  :type 'boolean)

(defun snake-case-word ()
  "Replace the word before point with its snake_case form."
  (interactive)
  (let ((end (point)))
    (skip-chars-backward "[:alnum:]")
    (let* ((start (point))
           (snake (s-snake-case (buffer-substring-no-properties start end))))
      (delete-region start end)
      (insert (if snake-upcase (upcase snake) snake)))))

(provide 'snake)
;;; snake.el ends here
