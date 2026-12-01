#lang racket/base
;; The owner's configuration directory (`~/.edom`, decision 0035): what the runtime loads
;; from it, and how a failure there is reported.
;;
;; The host checks every file of the directory before the runtime starts (owned by the
;; owner or root, not writable by others, in directories that are not either) and hands the
;; runtime each file's SHA-256 (`--owner-file SHA:PATH`). Here, once the guard is installed:
;;
;;   - a file below the directory is loaded only if its bytes still hash to what the host
;;     checked, and always from source: a `compiled/` directory there is never used, since
;;     the host did not check it;
;;   - a module of the directory may require by path only files of the directory
;;     (collections such as `control` or `racket/list` are the installation's and are fine).
;;
;; So every file the owner's init loads was checked, and its digest is part of what the core
;; seals (SEC-0072 extended).
;;
;; With `--owner-cache DIR` (a directory the host made and checked as it checks the owner's,
;; decision 0052), what a file compiles to is kept in DIR under a key made of the file's
;; checked SHA-256, its path, the digests of all the owner's checked files (a macro of one
;; file is expanded into another) and edom's Lisp and Racket (`runtime-key`). The file is
;; still hashed and compared before anything of it is used, so a changed file is never run
;; from the cache: its key is another, and it is compiled from its source again.

(require file/sha1
         racket/file
         racket/list
         racket/path
         syntax/modread
         "source-path.rkt"
         racket/string)

(provide (protect-out install-owner-guard!
         owner-dir
         owner-file?
         owner-cache-key
         init-failure-text))

;; The directory, as a complete, simplified directory path, or #f before the guard.
(define owner-dir #f)
;; Path string -> SHA-256 in hexadecimal.
(define owner-files (make-hash))
;; The directory compiled owner files are kept in, or #f.
(define owner-cache #f)

;; A path as the owner's files are compared: complete, simplified, and in Unicode's composed
;; form (NFC), since APFS finds a file by either form of its name and a `require` string
;; need not be written in the form the directory listing gave the host
;; (spec/lisp/runtime.md#R102).
(define (normal p)
  (define simple (simplify-path (path->complete-path (if (string? p) (string->path p) p))))
  (define text (path->string simple))
  (string->path (string-normalize-nfc text)))

(define (inside? dir p)
  (define d (explode-path dir))
  (define q (explode-path p))
  (and (<= (length d) (length q))
       (equal? d (take q (length d)))))

;; Whether `p` is below the owner's directory.
(define (owner-file? p)
  (and owner-dir (path? (normal p)) (inside? owner-dir (normal p))))

(define (check-manifest! path)
  (define key (path->string (normal path)))
  (define want (hash-ref owner-files key #f))
  (unless want
    (error 'edom "~a was not checked before the runtime started; it is not loaded (reload-init checks it)"
           key))
  (define got (bytes->hex-string (call-with-input-file path sha256-bytes)))
  (unless (equal? got want)
    (error 'edom "~a changed after it was checked; it is not loaded (reload-init checks it again)"
           key))
  got)

;; ----- the cache of compiled owner files ----------------------------------------------------

(define (sha256-hex . parts)
  (bytes->hex-string
   (sha256-bytes (open-input-bytes (string->bytes/utf-8 (format "~s" parts))))))

;; What the compiled form of an owner file depends on besides the owner's files: Racket's
;; version and virtual machine, and edom's Lisp (`lisp/`, its sources and the dependency
;; records of its compiled files, tests left out). Computed once; #f when edom's Lisp
;; cannot be found.
(define the-runtime-key 'unknown)
(define (runtime-key)
  (when (eq? the-runtime-key 'unknown)
    (set! the-runtime-key
          (with-handlers ([exn:fail? (lambda (e) #f)])
            (define lisp
              (simplify-path (build-path (collection-file-path "main.rkt" "runtime") 'up 'up)))
            (define parts
              (sort
               (for/list ([p (in-directory lisp (lambda (d)
                                                   (not (member (path->string (file-name-from-path d))
                                                                '("tests" "tools")))))]
                          #:when (regexp-match? #rx"[.](rkt|dep)$" (path->string p)))
                 (cons (path->string (find-relative-path lisp p))
                       (bytes->hex-string (call-with-input-file p sha256-bytes))))
               string<? #:key car))
            (sha256-hex (version) (system-type 'vm) parts))))
  the-runtime-key)

;; The key of `path`, whose bytes hash to `sha`, in the cache; #f when nothing is cached.
(define (owner-cache-key path sha)
  (define runtime (and owner-cache (runtime-key)))
  (and runtime
       (sha256-hex runtime
                   (sort (hash->list owner-files) string<? #:key car)
                   (path->string (normal path))
                   sha)))

(define (cache-file key)
  (build-path owner-cache (string-append key ".zo")))

;; The compiled module kept under `key`, or #f.
(define (read-cached key)
  (define zo (cache-file key))
  (and (file-exists? zo)
       (with-handlers ([exn:fail? (lambda (e) #f)])
         (define code
           (parameterize ([read-accept-compiled #t])
             (call-with-input-file zo read)))
         (and (compiled-module-expression? code) code))))

;; Keep `code` under `key`, written whole or not at all, and remove what no checked file
;; has as its key any more. A failure only means the next start compiles again.
(define (write-cached! key code)
  (with-handlers ([exn:fail? void])
    (define tmp (make-temporary-file "edom-~a.tmp" #f owner-cache))
    (call-with-output-file tmp #:exists 'truncate
      (lambda (out) (write code out)))
    (rename-file-or-directory tmp (cache-file key) #t)
    (define live
      (for/list ([(file sha) (in-hash owner-files)])
        (string-append (owner-cache-key file sha) ".zo")))
    (for ([p (in-list (directory-list owner-cache))])
      (define name (path->string p))
      (when (and (regexp-match? #rx"^[0-9a-f]+[.]zo$" name) (not (member name live)))
        (delete-file (build-path owner-cache p))))))

;; The owner file `path` compiled from its source, as the default load handler reads it.
(define (compile-owner-file path)
  (define stx
    (call-with-input-file path
      (lambda (in)
        (port-count-lines! in)
        (with-module-reading-parameterization
          (lambda () (read-syntax path in))))))
  (define form (check-module-form stx 'ignored path))
  (unless form
    (error 'edom "~a is not a module" (path->string path)))
  (compile form))

;; Declare the owner module at `path` (checked: its bytes hash to `sha`), from the cache when
;; it holds the file's compiled form, else compiled from the source and then kept.
(define (load-owner-module path sha)
  (define key (owner-cache-key path sha))
  (define code
    (or (and key (read-cached key))
        (let ([code (compile-owner-file path)])
          (when key (write-cached! key code))
          code)))
  (parameterize ([current-module-declare-name
                  (or (current-module-declare-name)
                      (make-resolved-module-path (normal path)))])
    (eval code)))

;; The file a resolved module name names, or #f.
(define (resolved-file r)
  (define name (and r (resolved-module-path-name r)))
  (cond
    [(path? name) name]
    [(and (pair? name) (path? (car name))) (car name)]
    [else #f]))

;; Whether `mp` names a module by file rather than by collection.
(define (by-file? mp)
  (cond
    [(string? mp) #t]
    [(path? mp) #t]
    [(and (pair? mp) (eq? (car mp) 'file)) #t]
    [(and (pair? mp) (eq? (car mp) 'submod) (pair? (cdr mp))) (by-file? (cadr mp))]
    [else #f]))

;; Install the guard for `dir` with the checked `files` (a list of (path-string . sha)),
;; keeping compiled files in `cache` when it is a directory.
(define (install-owner-guard! dir files [cache #f])
  (set! owner-dir (path->directory-path (normal dir)))
  (set! owner-cache (and cache (directory-exists? cache) (path->directory-path (normal cache))))
  (hash-clear! owner-files)
  (for ([f (in-list files)])
    (hash-set! owner-files (path->string (normal (car f))) (cdr f)))
  (define load/compiled (current-load/use-compiled))
  (current-load/use-compiled
   (lambda (path name)
     (cond
       [(owner-file? path)
        (define sha (check-manifest! path))
        ;; As the default handler does: relative requires resolve against the file.
        (define-values (dir _name _dir?) (split-path (normal path)))
        (parameterize ([current-load-relative-directory dir])
          (cond
            ;; A module asked for by name (not a submodule asked for only if it is
            ;; declared already, which the default handler does not load from source).
            [(and owner-cache (or (symbol? name) (and (pair? name) (car name))))
             (load-owner-module path sha)]
            [else ((current-load) path name)]))]
       [else (load/compiled path name)])))
  (define resolver (current-module-name-resolver))
  (current-module-name-resolver
   (case-lambda
     [(r ns) (resolver r ns)]
     [(mp source stx load?)
      (define r (resolver mp source stx load?))
      (define from (resolved-file source))
      (when (and from (owner-file? from) (by-file? mp))
        (define to (resolved-file r))
        (unless (and to (owner-file? to))
          (error 'require "~a may require files of ~a only, not ~a"
                 (path->string from) (path->string owner-dir) mp)))
      r])))

;; The srcloc of `e` in a file of the owner's directory (or `file`), if one is known.
(define (failure-location e file)
  (define (ours? src)
    (and (path? src) (or (owner-file? src) (equal? (normal src) (normal file)))))
  (define from-srclocs
    (and (exn:srclocs? e)
         (for/first ([loc (in-list ((exn:srclocs-accessor e) e))]
                     #:when (ours? (srcloc-source loc)))
           loc)))
  (or from-srclocs
      (and (exn? e)
           (for/first ([frame (in-list (continuation-mark-set->context (exn-continuation-marks e)))]
                       #:when (and (srcloc? (cdr frame)) (ours? (srcloc-source (cdr frame)))))
             (cdr frame)))))

;; What *Messages* says when the init file `file` failed with `e`: "keys.rkt:12: ...",
;; the path shortened to the part below the owner's directory.
(define (init-failure-text file e)
  (define (short p)
    (define n (normal p))
    (if (and owner-dir (inside? owner-dir n))
        (path->string (find-relative-path owner-dir n))
        (path->string n)))
  (define loc (failure-location e file))
  ;; Else the top-level form that was running, which the control language notes.
  (define noted
    (let ([form (noted-form)])
      (and form (or (owner-file? (car form)) (equal? (normal (car form)) (normal file)))
           form)))
  (define where
    (cond
      [loc (format "~a:~a" (short (srcloc-source loc)) (or (srcloc-line loc) "?"))]
      [noted (format "~a:~a" (short (car noted)) (cdr noted))]
      [else (short file)]))
  (define message (if (exn? e) (exn-message e) (format "raised ~e" e)))
  ;; Racket puts the full path in front of read and syntax errors; keep the short one.
  (define shortened
    (let ([full (and loc (path? (srcloc-source loc)) (path->string (srcloc-source loc)))])
      (if (and full (string-prefix? message full))
          (regexp-replace #rx"^[^ ]*: " message "")
          message)))
  (format "init failed: ~a: ~a" where shortened))
