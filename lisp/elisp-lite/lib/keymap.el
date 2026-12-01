;;; keymap.el --- keymaps as data for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual, "Keymaps". A keymap is a list
;; (keymap [PROMPT] (EVENT . BINDING)... . PARENT): a new binding goes at its front, a key
;; of several events goes through prefix keymaps made as needed, and a meta character is
;; stored as ESC followed by the character. These keymaps are data a library builds and
;; reads; what edom does with a key is its own keymap's business, except for the global
;; map, whose bindings of commands are also made edom key bindings (C-14).

(defalias 'edom--global-set-key (symbol-function 'global-set-key))
(defalias 'edom--define-key-primitive (symbol-function 'define-key))

(defvar meta-prefix-char 27)
(defvar mode-specific-map (make-sparse-keymap))
(defvar ctl-x-map (make-sparse-keymap))
(defvar esc-map (make-sparse-keymap))
(defvar help-map (make-sparse-keymap))
(defvar special-mode-map (make-sparse-keymap))
(defvar minibuffer-local-map (make-sparse-keymap))
(defvar-local edom--local-map nil) ; the current buffer's `current-local-map'

(defun edom--key-events (key)
  "KEY (a vector, or a string of characters) as a list of events, meta characters of a
string as Emacs reads them."
  (cond ((vectorp key)
         (mapcar (lambda (e)
                   (if (and (consp e) (not (eq (car e) 'menu-item)))
                       (aref (edom--modifier-list-event e) 0)
                     e))
                 key))
        ((stringp key)
         (mapcar (lambda (c) (if (and (>= c 128) (< c 256)) (logior (- c 128) #x8000000) c))
                 key))
        (t (signal 'wrong-type-argument (list 'arrayp key)))))

(defun edom--modifier-list-event (e)
  "An event written as (MODIFIER... BASE), such as (control ?c)."
  (let ((desc (mapconcat (lambda (m)
                           (pcase m (`control "C-") (`meta "M-") (`shift "S-")
                                  (`super "s-") (`hyper "H-") (`alt "A-")
                                  (_ (error "Invalid modifier %S" m))))
                         (butlast e) "")))
    (key-parse (concat desc (let ((b (car (last e))))
                              (if (symbolp b) (format "<%s>" b) (string b)))))))

(defun edom--split-meta (events)
  "EVENTS with each meta character turned into ESC and the character."
  (apply #'append
         (mapcar (lambda (e)
                   (if (and (integerp e) (/= 0 (logand e #x8000000)))
                       (list meta-prefix-char (logand e (lognot #x8000000)))
                     (list e)))
                 events)))

(defun keymapp (object)
  (or (eq (car-safe object) 'keymap)
      (and (symbolp object) object (fboundp object)
           (eq (car-safe (symbol-function object)) 'keymap))))

(defun edom--keymap (object)
  (if (and (symbolp object) object (fboundp object)) (symbol-function object) object))

(defun edom--keymap-entry (map event)
  "MAP's own (EVENT . BINDING) cell, or nil (its parent is not searched)."
  (let ((tail (cdr map)) (found nil))
    (while (and (consp tail) (not found) (not (eq (car tail) 'keymap)))
      (when (and (consp (car tail)) (equal (car (car tail)) event))
        (setq found (car tail)))
      (setq tail (cdr tail)))
    found))

(defun edom--keymap-binding (map event &optional accept-default)
  "EVENT's binding in MAP or its parents."
  (let ((map (edom--keymap map)) (result nil) (done nil))
    (while (and map (not done))
      (let ((entry (edom--keymap-entry map event)))
        (if entry (setq result (cdr entry) done t)
          (when accept-default
            (let ((d (edom--keymap-entry map t)))
              (when d (setq result (cdr d) done t))))
          (setq map (keymap-parent map)))))
    result))

(defun edom--keymap-set-1 (map event def)
  (let ((entry (edom--keymap-entry map event)))
    (if entry (setcdr entry def)
      (let ((after (if (stringp (car-safe (cdr map))) (cdr map) map)))
        (setcdr after (cons (cons event def) (cdr after)))))))

(defun define-key (keymap key def &optional remove)
  "Bind KEY to DEF in KEYMAP; with REMOVE, delete the binding instead."
  (let* ((map (edom--keymap keymap))
         (events (edom--split-meta (edom--key-events key))))
    (unless (keymapp map) (signal 'wrong-type-argument (list 'keymapp keymap)))
    (when (and (eq map global-map) (symbolp def) def (not remove))
      (edom--global-set-key key def))
    (while (cdr events)
      (let ((sub (edom--keymap-binding map (car events))))
        (cond ((keymapp sub) (setq map (edom--keymap sub)))
              ((null sub)
               (let ((new (make-sparse-keymap)))
                 (edom--keymap-set-1 map (car events) new)
                 (setq map new)))
              (t (error "Key sequence %s starts with non-prefix key %s"
                        (key-description key) (key-description (vector (car events)))))))
      (setq events (cdr events)))
    (if remove
        (let ((tail map))
          (while (cdr tail)
            (if (and (consp (car (cdr tail))) (equal (car (car (cdr tail))) (car events)))
                (setcdr tail (cdr (cdr tail)))
              (setq tail (cdr tail)))))
      (edom--keymap-set-1 map (car events) def))
    def))

(defun lookup-key (keymap key &optional accept-default)
  "KEY's binding in KEYMAP (or a list of keymaps): nil, the binding, or the number of
events that make a complete key when KEY is longer."
  (if (and (consp keymap) (not (eq (car keymap) 'keymap)))
      (seq-some (lambda (m) (let ((b (lookup-key m key accept-default))) (and (not (numberp b)) b)))
                keymap)
    (let ((events (edom--split-meta (edom--key-events key)))
          (map keymap) (n 0) (result nil) (done nil))
      (while (and events (not done))
        (if (not (keymapp map))
            (setq result n done t)
          (setq map (edom--keymap-binding map (car events) accept-default)
                n (1+ n) events (cdr events))))
      (if done result map))))

(defun keymap-parent (keymap)
  (let ((tail (cdr (edom--keymap keymap))))
    (while (and (consp tail) (not (eq (car tail) 'keymap))) (setq tail (cdr tail)))
    (and (eq (car-safe tail) 'keymap) tail)))

(defun set-keymap-parent (keymap parent)
  (let ((tail (edom--keymap keymap)))
    (while (and (consp (cdr tail)) (not (eq (car (cdr tail)) 'keymap))) (setq tail (cdr tail)))
    (setcdr tail parent)
    parent))

(defun copy-keymap (keymap)
  (let ((parent (keymap-parent keymap)) (out nil) (tail (cdr (edom--keymap keymap))))
    (while (and (consp tail) (not (eq (car tail) 'keymap)))
      (push (if (consp (car tail))
                (cons (car (car tail))
                      (if (eq (car-safe (cdr (car tail))) 'keymap)
                          (copy-keymap (cdr (car tail)))
                        (cdr (car tail))))
              (car tail))
            out)
      (setq tail (cdr tail)))
    (append (cons 'keymap (nreverse out)) parent)))

(defun map-keymap (function keymap)
  (let ((tail (cdr (edom--keymap keymap))))
    (while (consp tail)
      (cond ((eq (car tail) 'keymap) (setq tail (cdr tail)))
            ((consp (car tail)) (funcall function (car (car tail)) (cdr (car tail)))))
      (setq tail (cdr tail)))))

(defun define-key-after (keymap key definition &optional after)
  "Bind KEY in KEYMAP after the binding of event AFTER, or at the end."
  (let* ((map (edom--keymap keymap))
         (event (car (edom--split-meta (edom--key-events key))))
         (tail map) (inserted nil))
    (define-key map key nil t)
    (while (and (not inserted) (cdr tail) (not (eq (car (cdr tail)) 'keymap)))
      (when (and after (not (eq after t)) (eq (car-safe (car (cdr tail))) after))
        (setcdr (cdr tail) (cons (cons event definition) (cdr (cdr tail))))
        (setq inserted t))
      (setq tail (cdr tail)))
    (unless inserted (setcdr tail (cons (cons event definition) (cdr tail))))
    definition))

(defun suppress-keymap (map &optional _nodigits)
  (define-key map [remap self-insert-command] #'undefined)
  map)

(defun substitute-key-definition (olddef newdef keymap &optional _oldmap)
  (map-keymap (lambda (event binding)
                (cond ((eq binding olddef) (define-key keymap (vector event) newdef))
                      ((keymapp binding) (substitute-key-definition olddef newdef binding))))
              keymap))

;; Key descriptions ("Key Sequences": `key-valid-p' and the keymap-* functions).
(defun key-valid-p (keys)
  "Non-nil if KEYS is a valid key description: keys separated by one space, each
modifiers (A- C- H- M- s- S-) then a character, <NAME> or NUL RET LFD TAB ESC SPC DEL."
  (and (stringp keys)
       (string-match-p
        (concat "\\`\\(?:[ACHMsS]-\\)*\\(?:<[-_A-Za-z0-9]+>\\|NUL\\|RET\\|LFD\\|TAB\\|ESC\\|SPC\\|DEL\\|[^ ]\\)"
                "\\(?: \\(?:[ACHMsS]-\\)*\\(?:<[-_A-Za-z0-9]+>\\|NUL\\|RET\\|LFD\\|TAB\\|ESC\\|SPC\\|DEL\\|[^ ]\\)\\)*\\'")
        keys)
       ;; Modifiers go outside the brackets: <C-down> is written C-<down>.
       (not (string-match-p "<[ACHMsS]-" keys))
       t))

(defun keymap--check (key)
  (unless (key-valid-p key) (error "%S is not a valid key definition; see `key-valid-p'" key)))

(defun keymap-set (keymap key definition)
  "Bind KEY, a string `key-valid-p' accepts, to DEFINITION in KEYMAP. A DEFINITION that
is such a string too stands for those keys."
  (keymap--check key)
  (define-key keymap (key-parse key)
              (if (and (stringp definition) (key-valid-p definition))
                  (key-parse definition)
                definition)))

(defun keymap-unset (keymap key &optional remove)
  (keymap--check key)
  (define-key keymap (key-parse key) nil remove))

(defun keymap-set-after (keymap key definition &optional after)
  (keymap--check key)
  (define-key-after keymap (key-parse key) definition (and after (key-parse after))))

(defun keymap-lookup (keymap key &optional accept-default _no-remap _position)
  (keymap--check key)
  (let ((b (lookup-key (or keymap (current-global-map)) (key-parse key) accept-default)))
    (if (numberp b) nil b)))

(defun keymap-substitute (keymap olddef newdef &optional oldmap _prefix)
  (substitute-key-definition olddef newdef keymap oldmap))

(defun define-keymap (&rest definitions)
  "A new keymap with the bindings in DEFINITIONS (KEY DEFINITION pairs), after the
keywords :full, :parent, :suppress, :name, :prefix and :keymap."
  (let ((full nil) (parent nil) (suppress nil) (name nil) (prefix nil) (keymap nil))
    (while (keywordp (car definitions))
      (let ((k (pop definitions)) (v (pop definitions)))
        (pcase k
          (:full (setq full v)) (:parent (setq parent v)) (:suppress (setq suppress v))
          (:name (setq name v)) (:prefix (setq prefix v)) (:keymap (setq keymap v))
          (:repeat nil)
          (_ (error "Invalid keyword: %s" k)))))
    (let ((map (or keymap (if full (make-keymap name) (make-sparse-keymap name)))))
      (when suppress (suppress-keymap map (eq suppress 'nodigits)))
      (when parent (set-keymap-parent map parent))
      (while definitions
        (keymap-set map (pop definitions) (pop definitions)))
      (when prefix (defalias prefix map))
      map)))

(defmacro defvar-keymap (variable-name &rest defs)
  "Define VARIABLE-NAME as a keymap made by `define-keymap' from DEFS."
  (let ((opts nil) (doc nil))
    (while (keywordp (car defs))
      (let ((k (pop defs)) (v (pop defs)))
        (if (eq k :doc) (setq doc v)
          (unless (eq k :repeat) (setq opts (append opts (list k v)))))))
    `(defvar ,variable-name (define-keymap ,@opts ,@defs) ,@(and doc (list doc)))))

(defun make-sparse-keymap (&optional prompt) (if prompt (list 'keymap prompt) (list 'keymap)))
(defun make-keymap (&optional prompt) (make-sparse-keymap prompt))
(defun current-global-map () global-map)
(defun current-local-map () edom--local-map)
(defun use-local-map (keymap) (setq edom--local-map keymap) nil)
(defun use-global-map (keymap) (setq global-map keymap) nil)
(defun current-active-maps (&rest _)
  (delq nil (list edom--local-map (current-global-map))))
(defun key-binding (key &optional accept-default _no-remap _position)
  (let ((b (lookup-key (current-active-maps) key accept-default)))
    (if (numberp b) nil b)))
(defun global-key-binding (keys &optional accept-default)
  (let ((b (lookup-key (current-global-map) keys accept-default))) (if (numberp b) nil b)))
(defun local-key-binding (keys &optional accept-default)
  (and edom--local-map
       (let ((b (lookup-key edom--local-map keys accept-default))) (if (numberp b) nil b))))

(defun global-set-key (key command)
  (define-key (current-global-map) key command))
(defun global-unset-key (key) (define-key (current-global-map) key nil))
(defun local-set-key (key command)
  (unless edom--local-map (setq edom--local-map (make-sparse-keymap)))
  (define-key edom--local-map key command))
(defun local-unset-key (key) (when edom--local-map (define-key edom--local-map key nil)))
(defun keymap-global-set (key command &optional _interactive)
  (keymap-set (current-global-map) key command))
(defun keymap-global-unset (key &optional remove) (keymap-unset (current-global-map) key remove))
(defun keymap-global-lookup (keys &optional accept-default _message)
  (keymap-lookup (current-global-map) keys accept-default))
(defun keymap-local-set (key command &optional _interactive)
  (unless edom--local-map (setq edom--local-map (make-sparse-keymap)))
  (keymap-set edom--local-map key command))
(defun keymap-local-unset (key &optional remove)
  (when edom--local-map (keymap-unset edom--local-map key remove)))
(defun keymap-local-lookup (keys &optional accept-default _message)
  (and edom--local-map (keymap-lookup edom--local-map keys accept-default)))

;;; keymap.el ends here
