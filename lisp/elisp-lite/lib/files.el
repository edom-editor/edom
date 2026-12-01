;;; files.el --- more file-name and string functions for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual: "File Names", "File Attributes",
;; "Changing Files", "Text Comparison", "Size of Displayed Text".

;;;; File names.
(defun file-name-concat (directory &rest components)
  "DIRECTORY and COMPONENTS joined by single slashes; empty and nil parts are skipped."
  (let ((parts (delq nil (mapcar (lambda (p) (and p (not (equal p "")) p))
                                 (cons directory components)))))
    (if (null parts) ""
      (let ((out (car parts)))
        (dolist (p (cdr parts))
          (setq out (concat (if (string-suffix-p "/" out) out (concat out "/")) p)))
        out))))

(defun file-name-parent-directory (filename)
  "The directory FILENAME is in, as a directory name, or nil for the root."
  (let* ((expanded (directory-file-name filename))
         (parent (file-name-directory expanded)))
    (cond ((or (null parent) (equal parent "")) (if (equal expanded "/") nil "./"))
          ((equal (directory-file-name expanded) "/") nil)
          (t parent))))

(defun file-name-split (filename)
  "The parts of FILENAME between its slashes, in order. An absolute name's list starts
with \"\", and a directory name's (one ending in a slash) ends with \"\"."
  (split-string filename "/"))

(defun file-name-with-extension (filename extension)
  "FILENAME with its extension replaced by EXTENSION (a leading dot is allowed)."
  (let ((ext (string-trim-left extension "[.]")))
    (cond ((or (equal filename "") (equal ext ""))
           (error "Empty filename or extension"))
          ((directory-name-p filename)
           (error "Filename is a directory: %s" filename))
          (t (concat (file-name-sans-extension filename) "." ext)))))

(defun file-name-quoted-p (name &optional _top) (string-prefix-p "/:" (file-local-name name)))
(defun file-name-quote (name &optional _top)
  (let ((remote (file-remote-p name)))
    (if (file-name-quoted-p name) name
      (concat remote "/:" (file-local-name name)))))
(defun file-name-unquote (name &optional _top)
  (let ((local (file-local-name name)))
    (if (not (string-prefix-p "/:" local)) name
      (concat (file-remote-p name)
              (if (equal local "/:") "/" (substring local 2))))))

(defun file-remote-p (file &optional identification connected)
  "The remote prefix of FILE (\"/method:host:\"), or the part IDENTIFICATION names
(method, user, host, localname), or nil for a local name. Nothing connects: with
CONNECTED it is nil (spec/platform/remote-files.md §3.4)."
  (save-match-data
    (and (stringp file)
         (not connected)
         (not (string-prefix-p "/:" file))
         (string-match "\\`/\\(\\(?:[^/:|]+:[^/|]*|\\)*\\)\\([^/:|]+\\):\\(?:\\([^/:|@]+\\)@\\)?\\([^/:|#]*\\)\\(?:#[0-9]+\\)?:" file)
         (let ((prefix (match-string 0 file))
               (method (match-string 2 file))
               (user (match-string 3 file))
               (host (match-string 4 file))
               (local (substring file (match-end 0))))
           (cond ((null identification) prefix)
                 ((eq identification 'method) method)
                 ((eq identification 'user) user)
                 ((eq identification 'host) host)
                 ((eq identification 'localname) local)
                 (t nil))))))
(defun file-local-name (file)
  (let ((remote (file-remote-p file)))
    (if remote (substring file (length remote)) file)))

(defvar directory-abbrev-alist nil)
(defun directory-abbrev-make-regexp (directory)
  "A regexp for `directory-abbrev-alist' that matches DIRECTORY at the start of a file
name, followed by a slash or by the end of the name."
  (concat "\\`" (regexp-quote directory) "\\(/\\|\\'\\)"))
(defun directory-abbrev-apply (filename)
  "FILENAME with each entry (FROM . TO) of `directory-abbrev-alist' applied in turn: the
part FROM matches is replaced by TO."
  (let ((case-fold-search nil))
    (seq-reduce (lambda (name entry)
                  (if (string-match (car entry) name)
                      (replace-match (cdr entry) t t name)
                    name))
                directory-abbrev-alist
                filename)))

(defun temporary-file-directory () temporary-file-directory)
(defun make-nearby-temp-file (prefix &optional dir-flag suffix)
  (make-temp-file prefix dir-flag suffix))
(defmacro with-existing-directory (&rest body)
  "Run BODY with `default-directory' an existing directory."
  `(let ((default-directory
          (seq-find (lambda (d) (and d (file-exists-p d)))
                    (list default-directory (expand-file-name "~/") temporary-file-directory
                          "/")
                    "/")))
     ,@body))

(defvar edom--default-file-modes #o755)
(defun default-file-modes () edom--default-file-modes)
(defun set-default-file-modes (mode) (setq edom--default-file-modes mode) nil)
(defmacro with-file-modes (modes &rest body)
  (let ((old (make-symbol "old")))
    `(let ((,old (default-file-modes)))
       (unwind-protect (progn (set-default-file-modes ,modes) ,@body)
         (set-default-file-modes ,old)))))

(defun directory-empty-p (dir)
  "Non-nil if DIR is a directory holding nothing but `.' and `..'."
  (and (file-directory-p dir)
       (not (seq-some (lambda (name) (not (member name '("." ".."))))
                      (directory-files dir)))))
(defvar directory-files-no-dot-files-regexp "[^.]\\|\\.\\.\\.")
(defun directory-files-and-attributes (directory &optional full match nosort id-format _count)
  (mapcar (lambda (f) (cons f (file-attributes (if full f (expand-file-name f directory)) id-format)))
          (directory-files directory full match nosort)))

(defvar edom--file-change-times (make-hash-table :test 'equal))
(defun file-has-changed-p (file &optional tag)
  "Non-nil the first time it is asked about FILE (under TAG), and when FILE's size or
modification time differs from the last time."
  (let* ((key (cons (expand-file-name file) tag))
         (attrs (file-attributes file))
         (now (and attrs (list (file-attribute-size attrs)
                               (file-attribute-modification-time attrs))))
         (old (gethash key edom--file-change-times 'none)))
    (puthash key now edom--file-change-times)
    (and (not (equal old now)) now)))

(defun file-attribute-file-identifier (attributes)
  (list (nth 10 attributes) (nth 11 attributes)))
(defun file-attribute-collect (attributes &rest attr-names)
  (mapcar (lambda (name) (funcall (intern (format "file-attribute-%s" name)) attributes))
          attr-names))

;; The letter `ls -l' shows for each file type in the high bits of a mode (POSIX st_mode).
(defconst edom--file-type-letters
  '((#o140000 . ?s) (#o120000 . ?l) (#o060000 . ?b) (#o040000 . ?d)
    (#o020000 . ?c) (#o010000 . ?p)))

(defun edom--permission-triplet (bits special mark)
  "Three `ls -l' letters for the read, write and execute BITS (0 to 7). When SPECIAL (the
setuid, setgid or sticky bit) is set, the execute place shows MARK, or MARK upcased if
the execute bit is clear."
  (let ((exec (/= 0 (logand bits 1))))
    (string (if (/= 0 (logand bits 4)) ?r ?-)
            (if (/= 0 (logand bits 2)) ?w ?-)
            (cond ((not special) (if exec ?x ?-))
                  (exec mark)
                  (t (upcase mark))))))

(defun file-modes-number-to-symbolic (mode &optional filetype)
  "MODE, a number of file permission bits, as `ls -l' shows it, such as \"-rwxr-xr-x\".
FILETYPE, a character, is the first letter; without it the letter comes from MODE's
file-type bits."
  (let ((type (or filetype
                  (cdr (assq (logand mode #o170000) edom--file-type-letters))
                  ?-)))
    (concat (string type)
            (edom--permission-triplet (logand (ash mode -6) 7) (/= 0 (logand mode #o4000)) ?s)
            (edom--permission-triplet (logand (ash mode -3) 7) (/= 0 (logand mode #o2000)) ?s)
            (edom--permission-triplet (logand mode 7) (/= 0 (logand mode #o1000)) ?t))))

(defun edom--size-figure (value)
  "VALUE as few digits as a size needs: one decimal below 10, unless it rounds to a whole
number, and none from 10 up."
  (if (>= value 10)
      (number-to-string (round value))
    (let ((tenths (round (* value 10))))
      (if (zerop (% tenths 10))
          (number-to-string (/ tenths 10))
        (format "%d.%d" (/ tenths 10) (% tenths 10))))))

(defun file-size-human-readable (file-size &optional flavor space unit)
  "FILE-SIZE (in bytes) as a short string such as \"9.8k\". FLAVOR picks the steps: nil
for powers of 1024 with the letters k, M, G and so on; `si' for powers of 1000; `iec'
for powers of 1024 written KiB, MiB and so on. SPACE goes between the number and what
follows it, and UNIT (default \"B\" for `iec', else none) after the prefix."
  (let* ((step (if (eq flavor 'si) 1000.0 1024.0))
         (letters "kMGTPEZYRQ")
         (power 0)
         (value (float file-size)))
    (while (and (>= (abs value) step) (< power (length letters)))
      (setq value (/ value step) power (1+ power)))
    (let* ((prefix (cond ((zerop power) "")
                         ((eq flavor 'iec)
                          (concat (upcase (substring letters (1- power) power)) "i"))
                         (t (substring letters (1- power) power))))
           (suffix (concat prefix (or unit (if (eq flavor 'iec) "B" "")))))
      (concat (if (< value 0) (concat "-" (edom--size-figure (- value))) (edom--size-figure value))
              (if (equal suffix "") "" (or space ""))
              suffix))))

(defun file-size-human-readable-iec (size)
  "SIZE in bytes with IEC prefixes and a space, such as \"9.4 KiB\"."
  (file-size-human-readable size 'iec " "))

(defvar lisp-directory nil "Where Emacs's Lisp files are: elisp-lite has none.")
(defvar mounted-file-systems "\\`/\\(?:Volumes\\|mnt\\|media\\)/")
(defun exec-path () exec-path)
(defun make-lock-file-name (filename)
  (expand-file-name (concat ".#" (file-name-nondirectory filename))
                    (file-name-directory (expand-file-name filename))))

;;;; Strings.
(defun string-lines (string &optional omit-nulls keep-newlines)
  "STRING's lines; a final newline does not start an empty line."
  (if (equal string "") (if omit-nulls nil (list ""))
    (let ((lines nil) (start 0) (len (length string)))
      (while (< start len)
        (let ((newline (string-search "\n" string start)))
          (if (not newline)
              (progn (push (substring string start) lines) (setq start len))
            (let ((line (substring string start (if keep-newlines (1+ newline) newline))))
              (unless (and omit-nulls (or (equal line "") (equal line "\n")))
                (push line lines))
              (setq start (1+ newline))))))
      (nreverse lines))))

(defun string-distance (string1 string2 &optional bytecompare)
  "The Levenshtein distance between the strings, counting bytes with BYTECOMPARE."
  (if bytecompare
      (edom--levenshtein (encode-coding-string string1 'utf-8)
                         (encode-coding-string string2 'utf-8))
    (edom--levenshtein string1 string2)))
(defun edom--levenshtein (a b)
  (let* ((n (length a)) (m (length b)) (row (number-sequence 0 m)) (i 0))
    (setq row (vconcat row))
    (while (< i n)
      (let ((prev (aref row 0)) (j 0))
        (aset row 0 (1+ i))
        (while (< j m)
          (let ((up (aref row (1+ j))))
            (aset row (1+ j) (min (1+ up) (1+ (aref row j))
                                  (+ prev (if (eq (aref a i) (aref b j)) 0 1))))
            (setq prev up))
          (setq j (1+ j))))
      (setq i (1+ i)))
    (aref row m)))

(defvar regexp-unmatchable "\\`a\\`" "A regexp that matches nothing.")

(defun value< (a b)
  "Non-nil if A sorts before B: numbers, strings, symbols, markers, lists and vectors
\(lexicographically), of the same type."
  (cond
   ((and (numberp a) (numberp b)) (< a b))
   ((and (stringp a) (stringp b)) (string< a b))
   ((and (symbolp a) (symbolp b)) (string< (symbol-name a) (symbol-name b)))
   ((and (markerp a) (markerp b)) (< a b))
   ((and (listp a) (listp b))
    (while (and (consp a) (consp b) (equal (car a) (car b)))
      (setq a (cdr a) b (cdr b)))
    (cond ((and (consp a) (consp b)) (value< (car a) (car b)))
          ((consp b) t)
          ((consp a) nil)
          (t (and a b (value< a b)))))
   ((and (vectorp a) (vectorp b)) (value< (append a nil) (append b nil)))
   ((and (bufferp a) (bufferp b)) (string< (buffer-name a) (buffer-name b)))
   ((and (recordp a) (recordp b)) (value< (append (cdr (append (vconcat a) nil)) nil)
                                          (append (cdr (append (vconcat b) nil)) nil)))
   (t (signal 'type-mismatch (list a b)))))
(unless (get 'type-mismatch 'error-conditions)
  (define-error 'type-mismatch "Types do not match"))

(defun substitute-quotes (string)
  "STRING with ` and ' as the quotes `text-quoting-style' asks for (curved by default)."
  (pcase (text-quoting-style)
    ('curve (string-replace "'" "’" (string-replace "`" "‘" string)))
    ('straight (string-replace "`" "'" string))
    (_ string)))
(defvar text-quoting-style nil)
(defun text-quoting-style () (or text-quoting-style 'curve))

(defvar minibuffer-default-prompt-format " (default %s)"
  "How `format-prompt' shows a default: a format string with one %s.")

(defun format-prompt (prompt default &rest format-args)
  "PROMPT (formatted with FORMAT-ARGS if there are any), then DEFAULT shown through
`minibuffer-default-prompt-format' unless it is nil or \"\", then \": \". A list
DEFAULT shows its first element."
  (let ((shown (if (consp default) (car default) default)))
    (concat (if format-args (apply #'format prompt format-args) prompt)
            (if (or (null shown) (equal shown ""))
                ""
              (format minibuffer-default-prompt-format
                      (if (stringp shown) shown (format "%s" shown))))
            ": ")))

;;;; Rings ("Rings"). A ring is a record holding its capacity and its elements as a
;; list, newest first; index 0 is the newest and indexes wrap around.
(defun make-ring (size)
  "A new, empty ring with room for SIZE elements."
  (record 'edom-ring size nil))
(defun ring-p (object)
  "Non-nil if OBJECT is a ring."
  (and (recordp object) (eq (aref object 0) 'edom-ring)))
(defun edom--ring-items (ring)
  (unless (ring-p ring) (signal 'wrong-type-argument (list 'ring-p ring)))
  (aref ring 2))
(defun edom--ring-set-items (ring items) (aset ring 2 items))
(defun ring-size (ring)
  "How many elements RING has room for."
  (edom--ring-items ring)
  (aref ring 1))
(defun ring-length (ring)
  "How many elements RING holds."
  (length (edom--ring-items ring)))
(defun ring-empty-p (ring)
  "Non-nil if RING holds nothing."
  (null (edom--ring-items ring)))
(defun ring-elements (ring)
  "RING's elements as a new list, newest first."
  (copy-sequence (edom--ring-items ring)))
(defun ring-copy (ring)
  "A new ring with RING's capacity and the same elements."
  (record 'edom-ring (ring-size ring) (ring-elements ring)))
(defun edom--ring-position (ring index)
  "INDEX into RING's elements, wrapped into range; an error if RING is empty."
  (let ((n (ring-length ring)))
    (when (zerop n) (error "The ring is empty"))
    (mod index n)))
(defun ring-ref (ring index)
  "RING's element at INDEX: 0 is the newest, and other values wrap around."
  (nth (edom--ring-position ring index) (edom--ring-items ring)))
(defun ring-insert (ring item)
  "Add ITEM to RING as its newest element, dropping the oldest if RING is full; ITEM."
  (edom--ring-set-items ring (seq-take (cons item (edom--ring-items ring))
                                       (max 0 (ring-size ring))))
  item)
(defun ring-insert-at-beginning (ring item)
  "Add ITEM to RING as its oldest element, dropping the newest if RING is full."
  (let ((items (append (edom--ring-items ring) (list item))))
    (when (> (length items) (ring-size ring)) (setq items (cdr items)))
    (edom--ring-set-items ring items)
    nil))
(defun ring-remove (ring &optional index)
  "Take the element at INDEX (default the oldest) out of RING, and return it."
  (let* ((pos (edom--ring-position ring (or index -1)))
         (items (edom--ring-items ring))
         (item (nth pos items)))
    (edom--ring-set-items ring (append (seq-take items pos) (nthcdr (1+ pos) items)))
    item))
(defun ring-resize (ring size)
  "Give RING room for SIZE elements, dropping its oldest ones if they no longer fit."
  (edom--ring-set-items ring (seq-take (edom--ring-items ring) (max 0 size)))
  (aset ring 1 size)
  nil)
(defun ring-member (ring item)
  "The index in RING of the newest element `equal' to ITEM, or nil."
  (seq-position (edom--ring-items ring) item))

;;;; Environment ("System Environment").
(defmacro with-environment-variables (variables &rest body)
  "Run BODY with the environment variables of VARIABLES ((NAME VALUE) ...) set."
  `(let ((process-environment (copy-sequence process-environment)))
     ,@(mapcar (lambda (v) `(setenv ,(car v) ,(car (cdr v)))) variables)
     ,@body))

;;; files.el ends here
