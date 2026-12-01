#lang racket/base
;; Primitives: files, file names, coding and versions. Tier 1 of docs/design/decisions/elisp-lite.md (C-14):
;; the manual's "Files" chapter as far as file libraries such as f.el use it ("File Names",
;; "Information about Files", "Changing Files", "Contents of Directories", "Create/Delete
;; Dirs", "Reading from Files", "Writing to Files"), "Coding Systems" reduced to UTF-8,
;; Latin-1 and binary, and "Version Info".
;;
;; Every file access goes through Racket's file functions, so a package loaded under the
;; runtime's guard (lisp/runtime/package.rkt) reaches only its own directory and what the
;; owner granted it. Unibyte strings are ordinary strings of characters below 256 that are
;; marked in a weak table (core.rkt `unibyte-strings`).

(require racket/list
         racket/string
         racket/file
         racket/path
         "core.rkt"
         "strings.rkt"
         "buffer.rkt"
         "editing.rkt"
         (prefix-in api: "../runtime/api.rkt")
         (only-in "../runtime/package.rkt"
                  current-file-refusal-deferred exn:fail:guard-refused?))

(define-error! 'file-already-exists "File already exists" 'file-error)
(define-error! 'file-date-error "Cannot set file date" 'file-error)
(define-error! 'coding-system-error "Invalid coding system")

(define (str x) (if (string? x) x (wrong-type 'stringp x)))

;; A Racket filesystem error as the manual's file-error: (file-error "Doing" "reason" FILE).
(define (call-with-file-errors what file thunk)
  (with-handlers ([exn:fail:filesystem?
                   (lambda (e)
                     (define msg (exn-message e))
                     (define missing? (regexp-match? #rx"(?i:no such file|not found|cannot open|does not exist)" msg))
                     (define exists? (regexp-match? #rx"(?i:exists)" msg))
                     (signal (cond [exists? 'file-already-exists] [missing? 'file-missing] [else 'file-error])
                             (list what (if missing? "No such file or directory" msg) file)))])
    (thunk)))
(define-syntax-rule (with-file-errors what file body ...)
  (call-with-file-errors what file (lambda () body ...)))

;; In the sandboxed runtime the operating system refuses (EPERM) every file outside the
;; process's own directories. A guarded package's access to a directory the owner granted it
;; is then made by the core, which checks the grant and makes it below the directory's handle
;; (spec/security/broker.md#R66, R80): `thunk` is tried first, and on the OS's refusal, or
;; the in-process guard's, the runtime's file broker asks for `op` on `path`. The guard's
;; refusal is not asked about here (R82): the core, which holds the grants, decides and asks.
(define (os-refused? e)
  (and (exn:fail:filesystem:errno? e)
       (equal? (exn:fail:filesystem:errno-errno e) '(1 . posix))))
(define (refused? e)
  (or (os-refused? e) (exn:fail:guard-refused? e)))
(define (brokered op path data thunk)
  (define broker (api:current-file-broker))
  (if broker
      (with-handlers ([refused? (lambda (e) (broker op (if (path? path) (path->string path) path) data))])
        (parameterize ([current-file-refusal-deferred #t])
          (thunk)))
      (thunk)))
(define (latin-1 bytes) (bytes->string/latin-1 bytes))
(define (from-latin-1 text) (string->bytes/latin-1 text (char->integer #\?)))

;; ---------------------------------------------------------------------------------------------
;; Unibyte strings and coding systems

(define (mark-unibyte! s) (hash-set! unibyte-strings s #t) s)
(define (unibyte? s) (hash-ref unibyte-strings s #f))

(define (bytes->unibyte b)
  (mark-unibyte! (build-string (bytes-length b) (lambda (i) (integer->char (bytes-ref b i))))))
(define (unibyte->bytes s)
  (apply bytes (for/list ([c (in-string s)])
                 (define n (char->integer c))
                 (if (< n 256) n (wrong-type 'unibyte-string-p s)))))

(define (coding-kind c)
  (define name (cond [(null? c) "utf-8"]
                     [(symbol? c) (symbol->string c)]
                     [else (wrong-type 'symbolp c)]))
  (define base (regexp-replace #rx"-(unix|dos|mac)$" name ""))
  (cond [(member base '("utf-8" "utf-8-emacs" "prefer-utf-8" "undecided" "utf-8-auto" "mule-utf-8")) 'utf-8]
        [(member base '("binary" "no-conversion" "raw-text" "emacs-internal")) 'binary]
        [(member base '("latin-1" "iso-latin-1" "iso-8859-1")) 'latin-1]
        [(member base '("us-ascii" "ascii")) 'latin-1]
        [else (signal 'coding-system-error (list c))]))

(define (encode s coding)
  (case (coding-kind coding)
    [(utf-8) (if (unibyte? s) s (bytes->unibyte (string->bytes/utf-8 s)))]
    [(latin-1) (bytes->unibyte (string->bytes/latin-1 s (char->integer #\?)))]
    [(binary) (if (for/and ([c (in-string s)]) (char<? c #\u100)) (mark-unibyte! (string-copy s))
                  (bytes->unibyte (string->bytes/utf-8 s)))]))

(define (decode s coding)
  (define raw? (or (unibyte? s) (for/and ([c (in-string s)]) (char<? c #\u80))))
  (cond
    [(not raw?) s]
    [else
     (define b (unibyte->bytes s))
     (case (coding-kind coding)
       [(utf-8) (bytes->string/utf-8 b (integer->char #xFFFD))]
       [(latin-1) (bytes->string/latin-1 b)]
       [(binary) (bytes->unibyte b)])]))

;; `concat' and `substring' of unibyte strings give unibyte strings.
(define (ascii? s) (for/and ([c (in-string s)]) (char<? c #\u80)))
(let ([concat (cell-function (sym-cell 'concat))])
  (fset! 'concat
         (lambda args
           (define r (apply concat args))
           (when (and (ormap (lambda (a) (and (string? a) (unibyte? a))) args)
                      (andmap (lambda (a) (or (null? a) (and (string? a) (or (unibyte? a) (ascii? a))))) args))
             (mark-unibyte! r))
           r)))
(let ([substring (cell-function (sym-cell 'substring))])
  (fset! 'substring
         (lambda (s . args)
           (define r (apply substring s args))
           (when (and (string? s) (unibyte? s) (string? r)) (mark-unibyte! r))
           r)))

(defprim (encode-coding-string s coding . _) (encode (str s) coding))
(defprim (decode-coding-string s coding . _) (decode (str s) coding))
(defprim (unibyte-string . bytes)
  (mark-unibyte! (list->string (for/list ([b (in-list bytes)])
                                 (unless (and (exact-integer? b) (<= 0 b 255))
                                   (args-out-of-range b 0 255))
                                 (integer->char b)))))
(defprim (multibyte-string-p s)
  (bool (and (string? s) (not (unibyte? s)) (for/or ([c (in-string s)]) (char>? c #\u007f)))))
(defprim (string-to-unibyte s)
  (unless (for/and ([c (in-string (str s))]) (char<? c #\u100))
    (signal 'error (list "Cannot convert character to unibyte" s)))
  (mark-unibyte! (string-copy s)))
(defprim (string-as-unibyte s) (encode (str s) 'utf-8))
(defprim (string-to-multibyte s) (string-copy (str s)))
(defprim (string-as-multibyte s) (decode (str s) 'utf-8))
(defprim (string-bytes s) (if (unibyte? (str s)) (string-length s) (bytes-length (string->bytes/utf-8 s))))
(defprim (coding-system-p c) (bool (or (null? c) (with-handlers ([el-signal? (lambda (e) #f)]) (coding-kind c)))))
(defprim (check-coding-system c) (coding-kind c) c)
(defvar! 'coding-system-for-read '())
(defvar! 'coding-system-for-write '())
(defvar! 'buffer-file-coding-system 'utf-8)
(defvar! 'enable-multibyte-characters 't)
(void (funcall 'make-variable-buffer-local 'buffer-file-coding-system))
(void (funcall 'make-variable-buffer-local 'enable-multibyte-characters))

(defprim (set-buffer-multibyte flag)
  (define b (api:current-buffer-backend))
  (if (truthy? flag) (hash-remove! unibyte-buffers b) (hash-set! unibyte-buffers b #t))
  (el-set 'enable-multibyte-characters (bool (truthy? flag)))
  flag)

;; ---------------------------------------------------------------------------------------------
;; File names

(define (home) (path->string (find-system-path 'home-dir)))
(define (dir-name? s) (and (> (string-length s) 0) (char=? (string-ref s (sub1 (string-length s))) #\/)))
(define (as-dir s) (if (dir-name? s) s (string-append s "/")))
(define (strip-slash s) (if (and (> (string-length s) 1) (dir-name? s)) (substring s 0 (sub1 (string-length s))) s))

(defvar! 'default-directory (as-dir (path->string (current-directory))))
(defvar! 'temporary-file-directory (as-dir (path->string (find-system-path 'temp-dir))))
(defvar! 'user-emacs-directory "~/.emacs.d/")
(void (funcall 'make-variable-buffer-local 'default-directory))

(define (default-dir)
  (define d (el-symbol-value 'default-directory))
  (if (string? d) d (as-dir (path->string (current-directory)))))

;; `expand-file-name': absolute, with ~ expanded and . and .. resolved; a trailing slash is
;; kept.
(define (expand name [dir #f])
  (define n (str name))
  (define n* (cond [(string=? n "~") (home)]
                   [(string-prefix? n "~/") (string-append (as-dir (home)) (substring n 2))]
                   [else n]))
  (define base (let ([d (or dir (default-dir))])
                 (if (absolute-path? d) d (expand d))))
  (define full (if (absolute-path? n*) n* (string-append (as-dir base) n*)))
  (define parts (string-split full "/" #:trim? #f))
  (define kept
    (for/fold ([acc '()]) ([p (in-list parts)])
      (cond [(or (string=? p "") (string=? p ".")) acc]
            [(string=? p "..") (if (pair? acc) (cdr acc) acc)]
            [else (cons p acc)])))
  ;; A leading "//" (not "///") is kept, as POSIX allows it a meaning of its own.
  (define root (if (regexp-match? #rx"^//[^/]" full) "//" "/"))
  (define joined (string-append root (string-join (reverse kept) "/")))
  (if (and (or (dir-name? n*) (regexp-match? #rx"/[.][.]?$" n*) (member n* '("." "..")))
           (not (member joined '("/" "//"))))
      (string-append joined "/")
      joined))

(defprim (expand-file-name name [dir '()])
  (expand name (if (string? dir) dir #f)))
(defprim (file-name-as-directory name) (if (string=? name "") "./" (as-dir name)))
(defprim (directory-name-p name) (bool (dir-name? (str name))))
(defprim (directory-file-name name) (strip-slash (str name)))
(defprim (file-name-base [name '()])
  (define n (if (string? name) name ""))
  (define-values (_b file _d) (split-path (if (string=? n "") "x" n)))
  (regexp-replace #rx"(.)[.][^.]*$" (if (path? file) (path->string file) "") "\\1"))
(defprim (abbreviate-file-name name)
  (define h (strip-slash (home)))
  (cond [(string=? name h) "~"]
        [(string-prefix? name (string-append h "/")) (string-append "~" (substring name (string-length h)))]
        [else name]))
(defprim (file-relative-name name [dir '()])
  (define from (expand (if (string? dir) dir (default-dir))))
  (define to (expand name))
  (define a (string-split from "/"))
  (define b (string-split to "/"))
  (define common (let loop ([a a] [b b] [n 0])
                   (if (and (pair? a) (pair? b) (string=? (car a) (car b))) (loop (cdr a) (cdr b) (add1 n)) n)))
  (define ups (make-list (- (length a) common) ".."))
  (define rest (list-tail b common))
  (define rel (string-join (append ups rest) "/"))
  (define rel* (if (string=? rel "") "." rel))
  (if (and (dir-name? to) (not (string=? rel* "."))) (as-dir rel*) (if (and (dir-name? to) (string=? rel* ".")) "./" rel*)))
(defprim (file-truename name)
  (define full (expand name))
  ;; Resolve links along the existing prefix of the path.
  (let loop ([p full] [n 0])
    (cond [(> n 40) (signal 'file-error (list "Apparent cycle of symbolic links" name))]
          [(link-exists? p)
           (define target (path->string (resolve-path p)))
           (define-values (base _f _d) (split-path p))
           (loop (expand target (if (path? base) (path->string base) "/")) (add1 n))]
          [else
           (define-values (base file _d) (split-path p))
           (cond [(and (path? base) (not (equal? (path->string base) p)) (not (equal? (path->string base) "/")))
                  (define parent (funcall 'file-truename (strip-slash (path->string base))))
                  (define joined (string-append (as-dir parent) (if (path? file) (path->string file) "")))
                  (if (dir-name? full) (as-dir joined) joined)]
                 [else p])])))
(defprim (file-name-parent-directory name)
  (define full (strip-slash (expand name)))
  (if (string=? full "/") '()
      (let-values ([(base _f _d) (split-path full)])
        (if (path? base) (as-dir (path->string base)) '()))))
(defprim (substitute-in-file-name name)
  (regexp-replace* #rx"\\$([A-Za-z_][A-Za-z0-9_]*)|\\${([^}]*)}" (str name)
                   (lambda (all a b) (or (getenv (or a b)) all))))
(defprim (convert-standard-filename name) name)

;; ---------------------------------------------------------------------------------------------
;; Information about files

(define (exp* f) (expand (str f)))
(define (stat f) (file-or-directory-stat (exp* f) #t))

(defprim (file-exists-p f) (bool (let ([p (exp* f)]) (or (file-exists? p) (directory-exists? p) (link-exists? p)))))
(defprim (file-readable-p f)
  (define p (exp* f))
  (bool (and (or (file-exists? p) (directory-exists? p))
             (memq 'read (file-or-directory-permissions p)))))
(defprim (file-executable-p f)
  (define p (exp* f))
  (bool (and (or (file-exists? p) (directory-exists? p))
             (memq 'execute (file-or-directory-permissions p)))))
(defprim (file-writable-p f)
  (define p (exp* f))
  (bool (if (or (file-exists? p) (directory-exists? p))
            (memq 'write (file-or-directory-permissions p))
            (let-values ([(base _f _d) (split-path (strip-slash p))])
              (and (path? base) (directory-exists? base)
                   (memq 'write (file-or-directory-permissions base)))))))
(defprim (file-directory-p f) (bool (directory-exists? (exp* f))))
(defprim (file-accessible-directory-p f)
  (define p (exp* f))
  (bool (and (directory-exists? p) (memq 'execute (file-or-directory-permissions p)))))
(defprim (file-regular-p f) (bool (file-exists? (exp* f))))
(defprim (file-symlink-p f)
  (define p (strip-slash (exp* f)))
  (if (link-exists? p) (path->string (resolve-path p)) '()))
(defprim (file-name-absolute-p f) (bool (or (absolute-path? (str f)) (string-prefix? f "~"))))
(defprim (file-modes f . _)
  (define p (exp* f))
  (if (or (file-exists? p) (directory-exists? p)) (file-or-directory-permissions p 'bits) '()))
(defprim (set-file-modes f mode . _)
  (with-file-errors "Doing chmod" f (file-or-directory-permissions (exp* f) mode))
  '())
(defprim (file-newer-than-file-p a b)
  (define pa (exp* a))
  (define pb (exp* b))
  (define (exists? p) (or (file-exists? p) (directory-exists? p)))
  (bool (and (exists? pa)
             (or (not (exists? pb))
                 (> (hash-ref (file-or-directory-stat pa) 'modify-time-nanoseconds)
                    (hash-ref (file-or-directory-stat pb) 'modify-time-nanoseconds))))))

;; A time from nanoseconds since the epoch, as `current-time-list' asks: (HIGH LOW USEC PSEC)
;; or (TICKS . HZ).
(defvar! 'current-time-list 't)
(define (lisp-time ns)
  (cond [(truthy? (el-symbol-value 'current-time-list))
         (define s (quotient ns 1000000000))
         (define sub (remainder ns 1000000000))
         (list (quotient s 65536) (remainder s 65536) (quotient sub 1000) (* 1000 (remainder sub 1000)))]
        [else (cons ns 1000000000)]))

(define (mode-string st type)
  (define m (hash-ref st 'mode))
  (string-append
   (case type [(dir) "d"] [(link) "l"] [else "-"])
   (apply string-append
          (for/list ([shift (in-list '(6 3 0))])
            (define bits (bitwise-and (arithmetic-shift m (- shift)) 7))
            (string (if (bitwise-bit-set? bits 2) #\r #\-)
                    (if (bitwise-bit-set? bits 1) #\w #\-)
                    (if (bitwise-bit-set? bits 0) #\x #\-))))))

(defprim (file-attributes f [id-format '()])
  (define p (strip-slash (exp* f)))
  (cond
    [(not (or (file-exists? p) (directory-exists? p) (link-exists? p))) '()]
    [else
     (define st (file-or-directory-stat p #t))
     (define type (cond [(link-exists? p) 'link] [(directory-exists? p) 'dir] [else 'file]))
     (list (case type [(dir) 't] [(link) (path->string (resolve-path p))] [else '()])
           (hash-ref st 'hardlink-count)
           (if (eq? id-format 'string) (number->string (hash-ref st 'user-id)) (hash-ref st 'user-id))
           (if (eq? id-format 'string) (number->string (hash-ref st 'group-id)) (hash-ref st 'group-id))
           (lisp-time (hash-ref st 'access-time-nanoseconds))
           (lisp-time (hash-ref st 'modify-time-nanoseconds))
           (lisp-time (hash-ref st 'change-time-nanoseconds))
           (hash-ref st 'size)
           (mode-string st type)
           't
           (hash-ref st 'inode)
           (hash-ref st 'device-id))]))
(define-syntax-rule (defattrs [name i] ...)
  (begin (defprim (name attrs) (list-ref attrs i)) ...))
(defattrs [file-attribute-type 0] [file-attribute-link-number 1] [file-attribute-user-id 2]
  [file-attribute-group-id 3] [file-attribute-access-time 4] [file-attribute-modification-time 5]
  [file-attribute-status-change-time 6] [file-attribute-size 7] [file-attribute-modes 8]
  [file-attribute-inode-number 10] [file-attribute-device-number 11])

(defprim (executable-find command . _)
  (define dirs (string-split (or (getenv "PATH") "") ":"))
  (or (for/or ([d (in-list dirs)])
        (define p (build-path d command))
        (and (file-exists? p) (memq 'execute (file-or-directory-permissions p)) (path->string p)))
      '()))
(defprim (locate-dominating-file file name)
  (let loop ([dir (let ([e (expand file)]) (if (directory-exists? e) (as-dir e) (or (let-values ([(b _f _d) (split-path e)]) (and (path? b) (path->string b))) "/")))])
    (define hit (if (string? name)
                    (let ([p (string-append (as-dir dir) name)]) (or (file-exists? p) (directory-exists? p)))
                    (truthy? (funcall name dir))))
    (cond [hit (as-dir dir)]
          [(member (strip-slash dir) '("/" "")) '()]
          [else (let-values ([(b _f _d) (split-path (strip-slash dir))])
                  (if (path? b) (loop (path->string b)) '()))])))

;; ---------------------------------------------------------------------------------------------
;; Directories

(define (glob->regexp g)
  (string-append
   "^"
   (apply string-append
          (for/list ([c (in-string g)])
            (case c [(#\*) ".*"] [(#\?) "."] [(#\[) "["] [(#\]) "]"]
              [else (regexp-quote (string c))])))
   "$"))

(defprim (directory-files dir [full '()] [match '()] [nosort '()] [count '()])
  (define d (exp* dir))
  (define names
    (with-file-errors "Opening directory" dir
      (append '("." "..")
              (brokered 'list d #f (lambda () (map path->string (directory-list d)))))))
  (define kept (filter (lambda (n) (or (not (string? match)) (truthy? (funcall 'string-match-p match n))))
                       names))
  (define sorted (if (truthy? nosort) kept (sort kept string<?)))
  (define limited (if (exact-integer? count) (take sorted (min count (length sorted))) sorted))
  (if (truthy? full) (map (lambda (n) (string-append (as-dir d) n)) limited) limited))
(defprim (directory-files-recursively dir regexp [include-dirs '()] [predicate '()] [follow '()])
  (define d (exp* dir))
  (let walk ([d d])
    (define entries (sort (map path->string (directory-list d)) string<?))
    (append*
     (for/list ([n (in-list entries)])
       (define p (string-append (as-dir d) n))
       (cond [(and (directory-exists? p) (or (truthy? follow) (not (link-exists? p))))
              (define inner (if (or (null? predicate) (eq? predicate 't) (truthy? (funcall predicate p)))
                                (walk p) '()))
              (if (and (truthy? include-dirs) (truthy? (funcall 'string-match-p regexp n)))
                  (append inner (list p))
                  inner)]
             [(truthy? (funcall 'string-match-p regexp n)) (list p)]
             [else '()])))))
(defprim (file-expand-wildcards pattern [full '()] [regexp '()])
  (define absolute? (or (absolute-path? pattern) (string-prefix? pattern "~")))
  (define full-pattern (expand pattern))
  (define segments (string-split full-pattern "/"))
  (define matches
    (for/fold ([dirs '("/")]) ([seg (in-list segments)])
      (define wild? (regexp-match? #rx"[*?[]" seg))
      (append*
       (for/list ([d (in-list dirs)])
         (cond [(not wild?)
                (define p (string-append (as-dir d) seg))
                (if (or (file-exists? p) (directory-exists? p)) (list p) '())]
               [(directory-exists? d)
                (define rx (if (truthy? regexp) (pregexp seg) (pregexp (glob->regexp seg))))
                (for/list ([n (in-list (sort (map path->string (directory-list d)) string<?))]
                           #:when (and (regexp-match? rx n)
                                       (or (char=? (string-ref seg 0) #\.) (not (char=? (string-ref n 0) #\.)))))
                  (string-append (as-dir d) n))]
               [else '()])))))
  (if (or absolute? (truthy? full))
      matches
      (map (lambda (m) (funcall 'file-relative-name m (default-dir))) matches)))
(defprim (make-directory dir [parents '()])
  (define d (strip-slash (exp* dir)))
  (cond [(truthy? parents)
         (with-file-errors "Creating directory" dir
           (brokered 'make-directory d "parents" (lambda () (make-directory* d))))
         '()]
        [(or (directory-exists? d) (file-exists? d))
         (signal 'file-already-exists (list "File exists" d))]
        [else (with-file-errors "Creating directory" dir
                (brokered 'make-directory d #f (lambda () (make-directory d))))
              '()]))
(defprim (delete-directory dir [recursive '()] . _)
  (define d (strip-slash (exp* dir)))
  (with-file-errors "Removing directory" dir
    (if (truthy? recursive)
        (delete-directory/files d)
        (brokered 'delete-directory d #f (lambda () (delete-directory d)))))
  '())
(defprim (make-empty-file name [parents '()])
  (define p (exp* name))
  (when (truthy? parents)
    (let-values ([(b _f _d) (split-path p)]) (when (path? b) (make-directory* b))))
  (when (file-exists? p) (signal 'file-already-exists (list "File exists" p)))
  (with-file-errors "Creating file" name (call-with-output-file p void))
  '())

;; ---------------------------------------------------------------------------------------------
;; Changing files

;; NEWNAME as a directory name means "into that directory".
(define (target-name file newname)
  (define n (str newname))
  (if (dir-name? n)
      (string-append (as-dir (exp* n)) (path->string (file-name-from-path (strip-slash (exp* file)))))
      (exp* n)))

(define (refuse-existing! p ok what)
  (when (and (or (file-exists? p) (directory-exists? p) (link-exists? p)) (not (truthy? ok)))
    (signal 'file-already-exists (list what p))))

(defprim (delete-file f . _)
  (define p (strip-slash (exp* f)))
  (when (or (file-exists? p) (link-exists? p))
    (with-file-errors "Removing old name" f
      (brokered 'delete p #f (lambda () (delete-file p)))))
  '())
(define (where-to to ok) (string-append (if (truthy? ok) "1:" "0:") (if (path? to) (path->string to) to)))
(defprim (rename-file file newname [ok '()])
  (define to (target-name file newname))
  (refuse-existing! to ok "Renaming")
  (define from (strip-slash (exp* file)))
  (with-file-errors "Renaming" file
    (brokered 'rename from (where-to to ok) (lambda () (rename-file-or-directory from to #t))))
  '())
(defprim (copy-file file newname [ok '()] [keep-time '()] . _)
  (define to (target-name file newname))
  (refuse-existing! to ok "Copying")
  (with-file-errors "Copying" file
    (brokered 'copy (exp* file) (where-to to ok) (lambda () (copy-file (exp* file) to #t))))
  (when (truthy? keep-time)
    (file-or-directory-modify-seconds to (file-or-directory-modify-seconds (exp* file))))
  '())
(defprim (copy-directory dir newname [keep-time '()] [parents '()] [copy-contents '()])
  (define from (strip-slash (exp* dir)))
  (define to
    (if (and (not (truthy? copy-contents)) (dir-name? (str newname)) (directory-exists? (exp* newname)))
        (string-append (as-dir (exp* newname)) (path->string (file-name-from-path from)))
        (strip-slash (exp* newname))))
  (with-file-errors "Copying directory" dir
    (make-directory* to)
    (for ([n (in-list (directory-list from))])
      (define src (build-path from n))
      (define dst (build-path to n))
      (if (directory-exists? src)
          (copy-directory/files src dst)
          (copy-file src dst #t))))
  '())
(defprim (make-symbolic-link target linkname [ok '()])
  (define to (target-name target linkname))
  (when (and (truthy? ok) (or (file-exists? to) (link-exists? to))) (delete-file to))
  (refuse-existing! to ok "Making symbolic link")
  (with-file-errors "Making symbolic link" linkname (make-file-or-directory-link target to))
  '())
(defprim (add-name-to-file . _) (signal 'file-error (list "Hard links are not supported")))
(defprim (set-file-times f [time '()] . _)
  (define secs
    (cond [(null? time) (current-seconds)]
          [(and (pair? time) (exact-integer? (car time)) (exact-integer? (cdr time)))
           (quotient (car time) (cdr time))]
          [(pair? time) (+ (* (car time) 65536) (if (pair? (cdr time)) (cadr time) 0))]
          [(real? time) (exact-floor time)]
          [else (wrong-type 'time-p time)]))
  (with-file-errors "Setting file times" f (file-or-directory-modify-seconds (exp* f) secs))
  't)
(define (exact-floor x) (inexact->exact (floor x)))
(define (temp-suffix) (number->string (random 1000000000) 16))
(defprim (make-temp-name prefix) (string-append prefix (temp-suffix)))
(defprim (make-temp-file prefix [dir-flag '()] [suffix '()] [text '()])
  (define base (if (absolute-path? prefix) prefix
                   (string-append (as-dir (el-symbol-value 'temporary-file-directory)) prefix)))
  (let loop ()
    (define p (string-append base (temp-suffix) (if (string? suffix) suffix "")))
    (cond [(or (file-exists? p) (directory-exists? p)) (loop)]
          [(truthy? dir-flag) (make-directory p) p]
          [else (call-with-output-file p (lambda (o) (when (string? text) (write-string text o)))) p])))

;; ---------------------------------------------------------------------------------------------
;; Reading and writing

(define (current-unibyte?) (hash-ref unibyte-buffers (api:current-buffer-backend) #f))

(define (read-bytes-range path beg end)
  (define p (exp* path))
  (unless (file-exists? p) (signal 'file-missing (list "Opening input file" "No such file or directory" p)))
  (define all (with-file-errors "Opening input file" path
                (brokered 'read p #f (lambda () (file->bytes p)))))
  (define all-bytes (if (string? all) (from-latin-1 all) all))
  (define from (if (exact-integer? beg) (min beg (bytes-length all-bytes)) 0))
  (define to (if (exact-integer? end) (min end (bytes-length all-bytes)) (bytes-length all-bytes)))
  (values p (subbytes all-bytes from (max from to))))

(define (insert-contents! text)
  (define at (sub1 (pt)))
  (insert-at! at text)
  (api:buffer-set-point! at))

(defprim (insert-file-contents path [visit '()] [beg '()] [end '()] [replace '()])
  (define-values (p b) (read-bytes-range path beg end))
  (define coding (el-symbol-value 'coding-system-for-read))
  (define text (if (current-unibyte?)
                   (bytes->unibyte b)
                   (decode (bytes->unibyte b) (if (null? coding) 'utf-8 coding))))
  (when (truthy? replace) (delete-range! 0 (api:buffer-point-max)))
  (insert-contents! text)
  (list p (string-length text)))
(defprim (insert-file-contents-literally path [visit '()] [beg '()] [end '()] [replace '()])
  (define-values (p b) (read-bytes-range path beg end))
  (define text (bytes->unibyte b))
  (when (truthy? replace) (delete-range! 0 (api:buffer-point-max)))
  (insert-contents! text)
  (list p (string-length text)))

(define (output-bytes s)
  (define coding (el-symbol-value 'coding-system-for-write))
  (cond [(or (unibyte? s) (current-unibyte?)) (unibyte->bytes s)]
        [(not (null? coding)) (unibyte->bytes (encode s coding))]
        [else (string->bytes/utf-8 s)]))

(defprim (write-region start end filename [append '()] [visit '()] [lockname '()] [mustbenew '()])
  (define text
    (cond [(string? start) start]
          [(null? start) (api:buffer-substring 0 (api:buffer-point-max))]
          [else (let-values ([(a b) (region start end)]) (api:buffer-substring a b))]))
  (define unibyte (or (and (string? start) (unibyte? start)) (current-unibyte?)))
  (define data (if unibyte (unibyte->bytes text) (output-bytes text)))
  (define p (exp* filename))
  (when (and (truthy? mustbenew) (file-exists? p))
    (signal 'file-already-exists (list "File exists" p)))
  (with-file-errors "Opening output file" filename
    (cond
      [(exact-integer? append)
       (define old-read (if (file-exists? p) (brokered 'read p #f (lambda () (file->bytes p))) #""))
       (define old (if (string? old-read) (from-latin-1 old-read) old-read))
       (define at (min append (bytes-length old)))
       (define new (bytes-append (subbytes old 0 at) data
                                 (subbytes old (min (bytes-length old) (+ at (bytes-length data))))))
       (brokered 'write p (latin-1 new)
                 (lambda () (call-with-output-file p (lambda (o) (write-bytes new o)) #:exists 'truncate)))]
      [(truthy? append)
       (brokered 'append p (latin-1 data)
                 (lambda () (call-with-output-file p (lambda (o) (write-bytes data o)) #:exists 'append)))]
      [else
       (brokered 'write p (latin-1 data)
                 (lambda () (call-with-output-file p (lambda (o) (write-bytes data o)) #:exists 'truncate)))]))
  '())
(defprim (append-to-file start end filename) (funcall 'write-region start end filename 't))

;; ---------------------------------------------------------------------------------------------
;; Versions (manual, "Version Info" and `version-to-list'): "28.1" is (28 1); a separator then
;; snapshot, alpha, beta, pre or rc stands for -4, -3, -2, -1 and -1.

(define version-words '(("snapshot" . -4) ("alpha" . -3) ("beta" . -2) ("pre" . -1) ("rc" . -1)))

(define (version->list v)
  (unless (string? v) (wrong-type 'stringp v))
  (define (bad) (signal 'error (list "Invalid version syntax" v)))
  (let loop ([s (string-downcase v)] [acc '()])
    (cond
      [(string=? s "") (if (null? acc) (bad) (reverse acc))]
      [(regexp-match #rx"^[0-9]+" s)
       => (lambda (m) (loop (substring s (string-length (car m))) (cons (string->number (car m)) acc)))]
      [(regexp-match? #rx"^[.][0-9]" s) (loop (substring s 1) acc)]
      [(for/or ([w (in-list version-words)])
         (define m (regexp-match (pregexp (string-append "^[-._+ ]?" (car w) "[-._+ ]?")) s))
         (and m (cons (car m) (cdr w))))
       => (lambda (r) (loop (substring s (string-length (car r))) (cons (cdr r) acc)))]
      [(regexp-match #rx"^[-._+ ]?([a-z])" s)
       => (lambda (m) (loop (substring s (string-length (car m)))
                            (list* (- (char->integer (string-ref (cadr m) 0)) 96) -1 acc)))]
      [else (bad)])))

(define (version-compare a b)
  (let loop ([a a] [b b])
    (cond [(and (null? a) (null? b)) 0]
          [else
           (define x (if (null? a) 0 (car a)))
           (define y (if (null? b) 0 (car b)))
           (cond [(< x y) -1] [(> x y) 1]
                 [else (loop (if (null? a) a (cdr a)) (if (null? b) b (cdr b)))])])))

(defprim (version-to-list v) (version->list v))
(defprim (version-list-< a b) (bool (< (version-compare (list-copy* a) (list-copy* b)) 0)))
(defprim (version-list-= a b) (bool (= (version-compare (list-copy* a) (list-copy* b)) 0)))
(defprim (version-list-<= a b) (bool (<= (version-compare (list-copy* a) (list-copy* b)) 0)))
(defprim (version< a b) (bool (< (version-compare (version->list a) (version->list b)) 0)))
(defprim (version<= a b) (bool (<= (version-compare (version->list a) (version->list b)) 0)))
(defprim (version= a b) (bool (= (version-compare (version->list a) (version->list b)) 0)))
