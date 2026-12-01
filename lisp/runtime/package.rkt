#lang racket/base
;; Packages: who the runtime's requests are made for, and the guard around packages the
;; owner has not vouched for (docs/design/decisions/security.md SEC-0070, SEC-0071).
;;
;; Every file the runtime loads is a package, named as source files are named
;; (`source-file-string`: relative to the repository root when inside it). While a package
;; loads, and while its commands, hook handlers and process callbacks run, `current-package`
;; is its name; the client sends that name with `define-command` and `process-start`, and
;; the core records it as the command's principal. The name is the loader's, not the
;; command's claim of a source file.
;;
;; The init files (`--init`: edom's own `lisp/init/main.rkt` and the owner's `init.rkt`) run
;; with the owner's rights. A file given with `--package` is guarded: it and everything it
;; runs later do so under
;;   - a security guard: files only below its own directory (reading also the Racket
;;     installation's and the collections' files, which loading modules needs), no network,
;;     no programs (`subprocess`), no links; plus directories and hosts the owner granted;
;;   - a weaker code inspector for its own modules and its code, so that it cannot use
;;     protected exports: `ffi/unsafe`, and `current-package` itself, which is why a package
;;     cannot claim to be another.
;; A refusal raises an error in the package and tells the core (`access-refused`), which
;; asks the owner; what the owner grants comes back as `grant` and holds from then on.
;; Processes go through the core, which asks for its own grant (P-16).
;;
;; A confined principal (`confine-principal!`: the remote-control client, decision 0070) is
;; guarded too, with no directory of its own, and may not leave anything behind that runs
;; later: no commands, keys, hooks, settings, modes or packages (`check-unconfined!`). What
;; the owner granted it whole (`current-blanket-access`: 'net, 'file) holds while its code
;; runs.

(require racket/list
         racket/file
         (only-in racket/tcp tcp-listener?)
         (only-in racket/udp udp?)
         (only-in racket/path normalize-path)
         (only-in ffi/unsafe ffi-lib get-ffi-obj _fun _path _pointer malloc free cast _bytes)
         (only-in syntax/modread with-module-reading-parameterization check-module-form)
         file/sha1
         "error.rkt"
         "source-path.rkt")

(provide (protect-out current-package
                      current-chain
                      call-in-chain
                      (rename-out [real package-real-path]
                                  [readable-roots package-readable-roots])
                      call-as-package
                      load-package!
                      guard-package!
                      grant-package!
                      load-store-package!
                      call-with-owner-library
                      add-package-config!
                      run-package-configs!
                      install-store-guard!
                      store-package-name
                      package-guarded?
                      package-of-path
                      package-holds-path?
                      record-command-package!
                      command-package
                      current-access-refused-sink
                      current-file-refusal-deferred
                      exn:fail:guard-refused?
                      confine-principal!
                      package-confined?
                      check-unconfined!
                      current-blanket-access
                      principal-procedure
                      procedure-principal
                      plain-value
                      add-raised-converter!
                      add-plain-type!
                      add-result-checker!
                      set-racket-language-packages!
                      module-language))

;; command name -> the package that registered it last (or #f)
(define command-packages (make-hash))

(define (record-command-package! name)
  (hash-set! command-packages name (current-package)))

(define (command-package name) (hash-ref command-packages name #f))

;; The name of the package whose code runs, or #f (the runtime itself).
(define current-package (make-parameter #f))

;; The principals other than the owner the code that runs now acts for (protocol 22,
;; spec/security/principals.md#R62, R66): set from the invoke being run, and kept by what
;; its code leaves behind (a hook function, a timer, a process callback, advice; a thread
;; inherits it), so that the owner's code a guarded package ran acts for that package
;; whenever it runs. Each request is sent with it. Only ever made longer.
(define current-chain (make-parameter '()))

;; Call `thunk` in `chain` as well as the chain that runs now.
(define (call-in-chain chain thunk)
  (define now (current-chain))
  (if (null? chain)
      (thunk)
      (parameterize ([current-chain
                      (append now (filter (lambda (p) (not (member p now))) chain))])
        (thunk))))

;; Called with (package kind target) when a guard refuses; the client sends
;; `access-refused`.
(define current-access-refused-sink (make-parameter void))

;; What a guarded package may reach: `dir` is its own directory; `dirs` and `hosts` what
;; the owner granted (mutable lists).
(struct guarded (dir [dirs #:mutable] [hosts #:mutable] guard inspector))

;; package name -> guarded
(define guarded-packages (make-hash))

(define (package-guarded? name) (and name (hash-ref guarded-packages name #f) #t))

;; Whether `path` (complete, simplified) is at or below `dir`.
(define (path-under? path dir)
  (define p (explode-path path))
  (define d (explode-path dir))
  (and (>= (length p) (length d))
       (equal? (take p (length d)) d)))

(define (complete p)
  (simplify-path (path->complete-path p)))

;; `p` complete, with every link in it followed, as far as it exists: what the guard
;; compares (SEC-0089). A link inside a package's directory to a file outside it is the
;; file outside, also when that file does not exist (`normalize-path` follows a dangling
;; link to its target, spec/security/broker.md#R41). A path it cannot resolve (a link loop)
;; raises, never compares as the unresolved path. Runs file system calls, so a guard calls
;; it with its parent's rights.
;; The spelling the file system stores for existing path `p` (`realpath(3)`): on macOS's
;; case- and normalization-insensitive volumes `Notes` and `notes`, NFC and NFD `é`, name one
;; file, and the guard must compare one spelling of it (spec/security/broker.md#R59). `p`
;; itself when the call fails.
(define realpath-c
  (get-ffi-obj "realpath" (ffi-lib #f) (_fun _path _pointer -> _pointer) (lambda () #f)))
(define (stored-spelling p)
  (cond
    [(not realpath-c) p]
    [else
     (define buffer (malloc 4096 'raw)) ; PATH_MAX is 1024 on macOS
     (define got (realpath-c p buffer))
     (begin0 (if got (bytes->path (cast buffer _pointer _bytes)) p)
             (free buffer))]))

(define (real p [hops 0])
  (when (> hops 32)
    (raise (exn:fail (format "~a: more than 32 links" p) (current-continuation-marks))))
  (define c (complete p))
  (let loop ([q c] [rest '()])
    (cond
      [(or (link-exists? q) (file-exists? q) (directory-exists? q))
       (define r (with-handlers ([exn:fail? (lambda (e) (if (link-exists? q) #f (raise e)))])
                   (normalize-path q)))
       (cond
         [r (let ([r (stored-spelling r)])
              (simplify-path (if (null? rest) r (apply build-path r rest))))]
         ;; A link `normalize-path` cannot follow (its target's directory does not exist):
         ;; followed by hand, its target made complete against the link's directory.
         [else
          (define-values (dir _name _d?) (split-path q))
          (define target (resolve-path q))
          (define full (if (absolute-path? target) target (build-path dir target)))
          (real (if (null? rest) full (apply build-path full rest)) (add1 hops))])]
      [else
       (define-values (base name _dir?) (split-path q))
       ;; Without the trailing slash `split-path` leaves: `link-exists?` of `dir/` follows
       ;; the link, and would miss one.
       (if (path? base) (loop (strip-slash base) (cons name rest)) c)])))

(define (strip-slash p)
  (define-values (base name _dir?) (split-path p))
  (if (path? base) (build-path base name) p))

;; The runtime's own guard, for the file system calls of its checks.
(define runtime-guard (current-security-guard))

;; The guarded package whose directory holds `path` (a path or string; the deepest such
;; directory), or #f. What a guarded package can write there is its own code: a file loaded
;; from there runs as it (SEC-0092).
(define (package-of-path path)
  (and (or (path? path) (and (string? path) (not (string=? path ""))))
       (let ([r (parameterize ([current-security-guard runtime-guard])
                  (with-handlers ([exn:fail? (lambda (e) #f)]) (real path)))])
         (and r
              (for/fold ([best #f] [depth -1] #:result best)
                        ([(name g) (in-hash guarded-packages)]
                         #:when (guarded-dir g))
                (define d (guarded-real-dir g))
                (define n (length (explode-path d)))
                (if (and (> n depth) (path-under? r d)) (values name n) (values best depth)))))))

;; Whether guarded package `name`'s directory holds `path`.
(define (package-holds-path? name path)
  (define g (and name (hash-ref guarded-packages name #f)))
  (and g (guarded-dir g)
       (or (path? path) (and (string? path) (not (string=? path ""))))
       (let ([r (parameterize ([current-security-guard runtime-guard])
                  (with-handlers ([exn:fail? (lambda (e) #f)]) (real path)))])
         (and r (path-under? r (guarded-real-dir g))))))

;; A guarded package's directory with its links followed, computed once.
(define real-dirs (make-weak-hasheq))
(define (guarded-real-dir g)
  (or (hash-ref real-dirs g #f)
      (let ([d (parameterize ([current-security-guard runtime-guard]) (real (guarded-dir g)))])
        (hash-set! real-dirs g d)
        d)))

;; What every guarded package may read: the Racket installation and the collections.
;; That is the installation (three levels above its `collects`, as in
;; /nix/store/...-racket/share/racket/collects), the roots of compiled files and the
;; collections. Never the user's home directory, `/`, `/Users`, `/private`, `/tmp` or an
;; ancestor of one (a Racket installed at `~/Applications/Racket v9.3/` would otherwise make
;; the whole home directory readable), nor a directory others may write, nor the add-on
;; directory, which the runtime does not load from (spec/security/broker.md#R40).
(define (forbidden-root? r)
  (define home (with-handlers ([exn:fail? (lambda (e) #f)])
                 (real (find-system-path 'home-dir))))
  (or (for/or ([d (in-list (filter values (list home (string->path "/Users")
                                                (string->path "/private")
                                                (string->path "/tmp")
                                                (string->path "/private/tmp"))))])
        (path-under? d r))
      (with-handlers ([exn:fail? (lambda (e) #t)])
        (and (directory-exists? r)
             (not (zero? (bitwise-and (file-or-directory-permissions r 'bits) #o022)))))))
;; The add-on directory: its existence may be asked about, nothing in it read.
(define addon-root
  (with-handlers ([exn:fail? (lambda (e) #f)]) (real (find-system-path 'addon-dir))))
(define readable-roots
  (let* ([collects (complete (find-system-path 'collects-dir))]
         [install (complete (build-path collects 'up 'up 'up))])
    (filter
     (lambda (r) (not (forbidden-root? r)))
     (remove-duplicates
      (map real
           (filter (lambda (p) (and (path? p) (absolute-path? p)))
                   (append (list (build-path collects 'up) (find-system-path 'config-dir))
                           (list install)
                           (current-compiled-file-roots)
                           (current-library-collection-paths))))))))

;; A file the guard refuses while `current-file-refusal-deferred` is set is not asked about
;; here: the caller hands the access to the core's broker, which holds the one copy of the
;; grants and asks the owner itself (spec/security/broker.md#R82, P10). The guard then only
;; refuses, never allows, and never asks a second question about the same file.
(struct exn:fail:guard-refused exn:fail ())
(define current-file-refusal-deferred (make-parameter #f))

(define (refuse! name kind target who)
  (define deferred? (and (eq? kind 'file) (current-file-refusal-deferred)))
  (unless deferred?
    ((current-access-refused-sink) name kind target))
  (raise (exn:fail:guard-refused
          (format "~a: package ~a may not ~a ~a~a"
                  who name (if (eq? kind 'net) "reach" "use") target
                  (if deferred? "" " (the owner was asked)"))
          (current-continuation-marks))))

;; What the code running now was granted whole: 'net (every host), 'file (every file).
(define current-blanket-access (make-parameter '()))

;; The most ports, listeners and descriptors a guarded package holds at once (its
;; custodian's, at any depth): one more open fails in its code, so that no package's leaked
;; ports leave the runtime unable to open anything (spec/lisp/runtime.md#R99).
(define max-package-ports 256)

;; How many ports, TCP listeners and UDP sockets custodian `c` and the custodians below it
;; manage. Stops counting at `limit`.
(define (managed-ports c limit)
  (let loop ([todo (list c)] [n 0])
    (cond
      [(or (null? todo) (>= n limit)) n]
      [else
       (define items (with-handlers ([exn:fail? (lambda (e) '())])
                       (custodian-managed-list (car todo) runtime-custodian)))
       (define subs (filter custodian? items))
       (loop (append subs (cdr todo))
             (+ n (for/sum ([v (in-list items)])
                    (if (or (port? v) (tcp-listener? v) (udp? v)) 1 0))))])))

(define (check-port-count! name who)
  (define c (hash-ref package-custodians name #f))
  (when (and c (>= (managed-ports c max-package-ports) max-package-ports))
    (raise (exn:fail (format "~a: ~a has ~a files open" who name max-package-ports)
                     (current-continuation-marks)))))

(define (make-guard name dir)
  (define parent (current-security-guard))
  (define real-dir (and dir (real dir)))
  (define (granted-dir? path)
    (define g (hash-ref guarded-packages name #f))
    (or (and real-dir (path-under? path real-dir))
        (memq 'file (current-blanket-access))
        (and g (for/or ([d (in-list (guarded-dirs g))]) (path-under? path d)))))
  (make-security-guard
   parent
   ;; files
   (lambda (who path modes)
     (cond
       [(not path) (void)]
       [else
        (define p (complete path))
        ;; Compared with its links followed (SEC-0089), as the owner's code would. A path
        ;; with a link loop resolves to nothing, and is refused (R41).
        (define r (parameterize ([current-security-guard parent])
                    (with-handlers ([exn:fail? (lambda (e) #f)]) (real p))))
        (define writes? (or (memq 'write modes) (memq 'delete modes)))
        ;; An open is bounded by what the package holds open already (R99).
        (when (or (memq 'read modes) (memq 'write modes))
          (check-port-count! name who))
        (cond
          [(memq 'execute modes) (refuse! name 'file (path->string p) who)]
          [(not r) (refuse! name 'file (path->string p) who)]
          [(granted-dir? r) (void)]
          [(and (not writes?) (for/or ([root (in-list readable-roots)]) (path-under? r root)))
           (void)]
          ;; Whether the add-on directory exists, which libraries ask as they load
          ;; (`planet/config`): never what is in it (R40).
          [(and (equal? modes '(exists)) addon-root (path-under? r addon-root)) (void)]
          [else
           ;; Ask about the directory: what a grant would cover, in the spelling the file
           ;; system stores, so that one grant ends the questions (R59).
           (define-values (base _name _dir?) (split-path p))
           (define dir (if (path? base) base p))
           (define shown
             (path->string (or (parameterize ([current-security-guard parent])
                                 (with-handlers ([exn:fail? (lambda (e) #f)]) (real dir)))
                               dir)))
           (refuse! name 'file (regexp-replace #rx"(.)/$" shown "\\1") who)])]))
   ;; network
   (lambda (who host port mode)
     (check-port-count! name who)
     (define g (hash-ref guarded-packages name #f))
     (unless (or (memq 'net (current-blanket-access))
                 (and host g (member (string-downcase host) (guarded-hosts g))))
       (refuse! name 'net (or host "a port to listen on") who)))
   ;; links
   (lambda (who path target)
     (refuse! name 'file (path->string (complete path)) who))))

;; Run `thunk` as package `name`: with its guard and inspector if it is guarded.
;;
;; A guarded package's code runs on a thread of its own, made under its guard (SEC-0081):
;; whatever it does to its continuation (an abort to the default prompt, a continuation it
;; captured) ends at that thread's start, whose parameters are the guarded ones, never in
;; the caller's frames with the owner's rights. What it raises is turned, on that thread and
;; so still under its guard, into an exception the runtime made (`owner-safe-raised`): the
;; caller prints or matches that, never a value of the package's, whose printer, name or
;; accessors would run the package's code as the owner. A break of the caller is passed on
;; to the thread, and a break that ends the thread is raised again in the caller. The
;; values it returns are returned as they are: a caller that prints or examines them does
;; so in its own `call-as-package`. `#:custodian` makes the thread under that custodian.
;; Code of the package already running as it (`current-package` is it, under its guard)
;; calls straight on.
(define (call-as-package name thunk #:custodian [custodian #f])
  (define g (and name (hash-ref guarded-packages name #f)))
  (cond
    [(not g) (parameterize ([current-package name]) (thunk))]
    [(and (not custodian)
          (equal? (current-package) name)
          (eq? (current-security-guard) (guarded-guard g)))
     (thunk)]
    [else (call-guarded name g thunk custodian)]))

;; Each guarded package's custodian, made at its first call under the runtime's own: its
;; code's threads, ports and listeners are its, and `custodian-shutdown-all` of the
;; `current-custodian` it sees ends only them, never the runtime (spec/lisp/runtime.md#R88).
(define runtime-custodian (current-custodian))
(define package-custodians (make-hash))
(define (package-custodian name)
  (or (hash-ref package-custodians name #f)
      (let ([c (make-custodian runtime-custodian)])
        (hash-set! package-custodians name c)
        c)))

;; What `exit` does in a guarded package's code: it may not end the runtime.
(define ((guarded-exit name) _v)
  (raise (exn:fail (format "~a may not end the Lisp runtime (exit)" name)
                   (current-continuation-marks))))

;; The runtime's own handlers, as it started: what declares a library's module for guarded
;; code, and what evaluates guarded code's forms once `guarded-eval` has checked them.
(define runtime-eval (current-eval))
(define runtime-load (current-load))
(define runtime-resolver (current-module-name-resolver))

;; The root of a resolved module name: a path, or a symbol.
(define (resolved-root n)
  (define x (resolved-module-path-name n))
  (if (pair? x) (car x) x))

;; Refuse a module declaration guarded package `name` would make under a name outside its
;; own directory (spec/lisp/runtime.md#R95): a module another principal requires by that name
;; would run the package's body as that principal. Its own modules are declared under their
;; files' names, in its directory; a library's module is declared from its file, by the
;; library loader (`declare-library!`), never through guarded code's `eval`.
(define (check-declare-name! name g)
  (define n (current-module-declare-name))
  (when n
    (define root (resolved-root n))
    (unless (and (path? root) (guarded-dir g) (path-under? (complete root) (guarded-dir g)))
      (raise (exn:fail (format "~a may not declare the module ~a: a package declares modules only under its own files' names"
                               name (if (path? root) (path->string root) root))
                       (current-continuation-marks))))))

;; What `current-eval` is in guarded code: the runtime's, after the check above.
(define ((guarded-eval name g) form)
  (check-declare-name! name g)
  (runtime-eval form))

;; Declare the library module at `path` (`name` as a load handler gets it) for guarded code,
;; from its file, as the runtime would: the runtime's evaluator, load handler and module name
;; resolver, the original inspector, the default readtable, and `loader` (the handler doing
;; this) for the modules it requires in turn. Whatever handlers the guarded code set are not
;; used, so it cannot put another module's body in the file's place (R95). The name it is
;; declared under is the file's own.
(define (declare-library! loader path name)
  (define declared (current-module-declare-name))
  (when declared
    (define root (resolved-root declared))
    (unless (and (path? root) (equal? (complete root) (complete path)))
      (raise (exn:fail (format "~a may not be declared as ~a" path root)
                       (current-continuation-marks)))))
  (parameterize ([current-eval runtime-eval]
                 [current-load runtime-load]
                 [current-module-name-resolver runtime-resolver]
                 [current-load/use-compiled loader]
                 [current-code-inspector runtime-inspector]
                 [current-readtable #f])
    (base-loader path name)))

;; The compiled-load handler under guarded code's own loader: the runtime's, or the store's
;; once `install-store-guard!` has put it in place.
(define base-loader (current-load/use-compiled))
(define runtime-inspector (current-code-inspector))

;; ---------------------------------------------------------------------------------------------
;; The languages guarded code is written in (spec/lisp/runtime.md#R103, D9)
;;
;; A guarded module written in a Racket language can start a place (`dynamic-place` of
;; `'#%place`), which runs with the default security guard, inspector and loader: the owner's
;; rights. Nothing inside the process can refuse it (runtime D9). So a runtime the operating
;; system does not confine loads guarded modules only in the languages that cannot name
;; Racket: the control Lisp and elisp-lite (elisp-lite.md R113). The sandboxed runtime, which
;; Seatbelt confines (spec/security/broker.md#R62), allows every language.

;; The languages a guarded module may be written in outside the sandbox.
(define guarded-languages '("control" "elisp-lite"))

;; Whether guarded modules may be written in any language: set only by the sandboxed runtime
;; (`--sandboxed`) and by the tests of the guard as the sandbox's second layer.
(define racket-language-packages? #f)
(define (set-racket-language-packages! allowed?)
  (set! racket-language-packages? (and allowed? #t)))

;; The language a module's text names: the module path after `#lang` (or `#!`) at its start,
;; after white space and `;` comments; #f when it names none (a `#reader`, a `module` form,
;; anything else).
(define (module-language bytes)
  (define text (bytes->string/utf-8 bytes #\?))
  (define m (regexp-match #px"^(?:\\s|;[^\n]*(?:\n|$))*#(?:lang |!)([^\\s]+)" text))
  (and m (cadr m)))

;; Refuse module `path` of guarded package `name`, whose text is `bytes`, unless it is written
;; in a language of `guarded-languages` or the runtime allows every language.
(define (check-guarded-language! name path bytes)
  (unless racket-language-packages?
    (define lang (module-language bytes))
    (unless (member lang guarded-languages)
      (raise (exn:fail (format "load-package: ~a may not load ~a, which is ~a: outside the sandbox a guarded package is written in #lang control or #lang elisp-lite, since code in a Racket language can start a place that the guard does not hold (spec/lisp/runtime.md#R103)"
                               name path (if lang (format "#lang ~a" lang) "written in no #lang"))
                       (current-continuation-marks))))))

;; A guarded package's own module, outside the sandbox: read once, its language checked, and
;; declared from those bytes, never from a `compiled/` directory the package could have
;; written (a `.zo` compiled from another language).
(define (load-own-module! name path expected)
  (define bytes (call-with-input-file path (lambda (in) (read-bytes-all in))))
  (check-guarded-language! name path bytes)
  (define-values (base _n _d) (split-path (complete path)))
  (parameterize ([current-load-relative-directory base])
    (cond
      ;; A submodule asked for only if it is declared: it is, from these bytes, or it is not
      ;; to be loaded for it.
      [(and (pair? expected) (not (car expected))) (void)]
      [else (load-module-from-bytes path bytes)])))

(define (read-bytes-all in)
  (let ([b (read-bytes (* 64 1024 1024) in)])
    (if (eof-object? b) #"" b)))

;; What `current-load/use-compiled` is in guarded code: a file of its own directory is loaded
;; under its inspector (and, in a store package, checked against its digest; outside the
;; sandbox, checked for its language, R103); any other is a library, declared from its file by
;; `declare-library!`.
(define ((guarded-loader name g) path expected)
  (cond
    [(and (guarded-dir g) (path-under? (complete path) (guarded-dir g)))
     (parameterize ([current-code-inspector (guarded-inspector g)])
       (if (or racket-language-packages? (store-dir-of path))
           (base-loader path expected)
           (load-own-module! name path expected)))]
    ;; Only the installation's and the collections' modules are libraries, declared with
    ;; the runtime's inspector (spec/security/broker.md#R58).
    [(installation-module? path)
     (check-library-for-guarded! path)
     (declare-library! (guarded-loader name g) path expected)]
    ;; Any other file, one in a directory granted to the package above all, is refused: a
    ;; module the package could write there, declared with the runtime's inspector, would
    ;; use `ffi/unsafe` and the runtime's protected exports.
    [else
     (raise (exn:fail (format "load: package ~a may not load ~a: a guarded package loads modules only from its own directory and the Racket installation (spec/security/broker.md#R58)"
                              name path)
                      (current-continuation-marks)))]))

;; Each guarded principal's own top-level namespace, sharing the runtime's module registry
;; (its modules are the runtime's instances) but none of the top-level variables of a
;; namespace the owner's code evaluates in (R96).
(define-namespace-anchor package-anchor)
(define package-namespaces (make-hash))
(define (package-namespace name)
  (or (hash-ref package-namespaces name #f)
      (let ([ns (namespace-anchor->empty-namespace package-anchor)])
        (parameterize ([current-namespace ns]) (namespace-require 'racket/base))
        (hash-set! package-namespaces name ns)
        ns)))

(define (call-guarded name g thunk custodian)
  ;; A package whose custodian was shut down (its own `custodian-shutdown-all`, or a
  ;; limit) stays stopped until the runtime restarts, and says so, rather than every call
  ;; failing in `thread` with Racket's own message (spec/lisp/runtime.md#R97).
  (when (custodian-shut-down? (or custodian (package-custodian name)))
    (raise-edom-error "package-stopped"
                      "~a was stopped; restart Lisp (restart-lisp) to run it again"
                      name))
  (define result #f) ; set once, by the thread: (values . vs), (raise e) or (break kind)
  ;; The thread's own prompt is inside the guarded parameterization: an abort to the
  ;; default prompt tag at a thread's start would run with the parameters the thread
  ;; started from outside any `parameterize`, which are the owner's.
  (define (run parameterization)
    (call-with-parameterization
     parameterization
     (lambda ()
       (define r
         (call-with-continuation-prompt
          (lambda ()
            (with-handlers ([(lambda (v) #t)
                             (lambda (v)
                               (if (exn:break? v)
                                   (list 'break (break-kind v))
                                   (list 'raise (owner-safe-raised v))))])
              (call-with-values thunk
                                (lambda vs
                                  ;; Still as the package: what it hands back (SEC-0105).
                                  (for* ([check (in-list result-checkers)] [v (in-list vs)])
                                    (check v))
                                  (cons 'values vs)))))
          (default-continuation-prompt-tag)
          ;; As the default handler: call a thunk given, here, under the guard.
          (lambda args
            (when (and (= (length args) 1) (procedure? (car args))
                       (procedure-arity-includes? (car args) 0))
              (with-handlers ([(lambda (v) #t) void]) ((car args))))
            #f)))
       (unless result (set! result r)))))
  (define th
    (parameterize ([current-package name]
                   [current-security-guard (guarded-guard g)]
                   [current-code-inspector (guarded-inspector g)]
                   [current-custodian (or custodian (package-custodian name))]
                   [exit-handler (guarded-exit name)]
                   ;; A plumber of its own (SEC-0090): a flush callback the code adds is
                   ;; never run by the owner's plumber when the runtime exits.
                   [current-plumber (make-plumber)]
                   ;; The environment without its secrets (SEC-0092): `getenv` and
                   ;; `environment-variables-names` see only these.
                   [current-environment-variables (guarded-environment)]
                   ;; Neither the caller's rights nor its namespace (SEC-0131): what the
                   ;; owner granted the confined principal whole is that principal's, set
                   ;; inside its own call; a namespace the owner evaluates in is the owner's.
                   [current-blanket-access '()]
                   [current-namespace (package-namespace name)]
                   ;; Its forms are evaluated only after their module name is checked.
                   [current-eval (guarded-eval name g)]
                   [current-load/use-compiled (guarded-loader name g)])
      (define parameterization (current-parameterization))
      (thread (lambda () (run parameterization)))))
  (let wait ()
    (with-handlers ([exn:break? (lambda (e) (break-thread th (break-kind e)) (wait))])
      (sync (thread-dead-evt th))))
  (define r result)
  (cond
    [(not r)
     (raise (exn:fail (format "~a: the package's code ended without returning: it was stopped, ran out of memory, or jumped out of its call"
                              name)
                      (current-continuation-marks)))]
    [(eq? (car r) 'values) (apply values (cdr r))]
    [(eq? (car r) 'raise) (raise (cadr r))]
    [else (raise-break (cadr r))]))

;; The variables of the owner's environment that guarded code sees: none that hold a secret
;; (tokens, keys, agents' sockets), only what locale, time, paths and the terminal need.
(define guarded-environment-names
  '(#"HOME" #"USER" #"LOGNAME" #"PATH" #"TZ" #"TZDIR" #"LANG" #"LC_ALL" #"LC_CTYPE"
    #"LC_MESSAGES" #"LC_COLLATE" #"LC_NUMERIC" #"LC_TIME" #"TERM" #"TMPDIR" #"SHELL"))

(define (guarded-environment)
  (define env (current-environment-variables))
  (apply make-environment-variables
         (for*/list ([n (in-list guarded-environment-names)]
                     [v (in-value (environment-variables-ref env n))]
                     #:when v
                     [x (in-list (list n v))])
           x)))

(define (break-kind e)
  (cond [(exn:break:hang-up? e) 'hang-up]
        [(exn:break:terminate? e) 'terminate]
        [else #f]))

;; Raise a break of `kind` in this thread, as `break-thread` would have.
(define (raise-break kind)
  (call-with-escape-continuation
   (lambda (k)
     (raise ((case kind
               [(hang-up) exn:break:hang-up]
               [(terminate) exn:break:terminate]
               [else exn:break])
             "user break" (current-continuation-marks) k)))))

;; A procedure that runs `proc` as package `name` (with `call-as-package`), whoever calls it:
;; what a guarded package leaves for others to call (an Elisp function, a watcher). Its
;; arity is `proc`'s. Calling it from the package's own code costs a parameter lookup.
(define principal-procedures (make-weak-hasheq))
(define (principal-procedure name proc)
  (cond
    [(not (package-guarded? name)) proc]
    [(hash-ref principal-procedures proc #f) proc]
    [else
     (define-syntax-rule (as-package e) (call-as-package name (lambda () e)))
     (define wrapped
       (case (procedure-arity proc)
         [(0) (lambda () (as-package (proc)))]
         [(1) (lambda (a) (as-package (proc a)))]
         [(2) (lambda (a b) (as-package (proc a b)))]
         [(3) (lambda (a b c) (as-package (proc a b c)))]
         [else
          (procedure-reduce-arity (lambda args (as-package (apply proc args)))
                                  (procedure-arity proc))]))
     (hash-set! principal-procedures wrapped name)
     wrapped]))

;; The package `proc` runs as, if it is a `principal-procedure`.
(define (procedure-principal proc) (hash-ref principal-procedures proc #f))

;; ---------------------------------------------------------------------------------------------
;; What crosses out of a package's code (SEC-0081)
;;
;; Run on the package's thread, under its guard. An exception is rebuilt from its message
;; (a string: it cannot run code), its continuation marks and, for the kinds the runtime
;; looks at, what tells them apart; anything else raised becomes an exn:fail whose message
;; is the value as printed there. Data in an exception (an Elisp signal's) keeps what is
;; plain (`plain-value`). Front ends add converters for their own exceptions.

;; Run on the package's thread, as it, on each value its code returns to code of another
;; principal: Elisp claims the lambda lists in it (SEC-0105).
(define result-checkers '())
(define (add-result-checker! check)
  (set! result-checkers (append result-checkers (list check))))

;; (predicate . converter), the first that answers #t converts.
(define raised-converters '())
(define (add-raised-converter! pred convert)
  (set! raised-converters (append raised-converters (list (cons pred convert)))))

;; (predicate . copier) for a front end's own plain values: copier takes the value and
;; `plain-value` for its parts.
(define plain-types '())
(define (add-plain-type! pred copy)
  (set! plain-types (append plain-types (list (cons pred copy)))))

(define (owner-safe-raised v)
  (with-handlers ([(lambda (x) #t)
                   (lambda (x)
                     (exn:fail "a package's code raised a value that could not be described"
                               (current-continuation-marks)))])
    (cond
      [(for/first ([c (in-list raised-converters)] #:when ((car c) v)) c)
       => (lambda (c) ((cdr c) v))]
      [(exn? v) (owner-safe-exn v)]
      [else (exn:fail (string-append "raised " (described v)) (current-continuation-marks))])))

;; A string, copied if it is mutable, or `fallback`.
(define (safe-string s [fallback "?"])
  (if (string? s) (string->immutable-string s) fallback))

(define (safe-marks e)
  (define m (exn-continuation-marks e))
  (if (continuation-mark-set? m) m (current-continuation-marks)))

(define (safe-srclocs e)
  (if (exn:srclocs? e)
      (let ([locs ((exn:srclocs-accessor e) e)])
        (if (list? locs)
            (for/list ([l (in-list locs)] #:when (srcloc? l))
              (define (n x) (and (exact-integer? x) x))
              (define src (srcloc-source l))
              (srcloc (and (or (path? src) (symbol? src) (string? src))
                           (if (string? src) (string->immutable-string src) src))
                      (n (srcloc-line l)) (n (srcloc-column l))
                      (n (srcloc-position l)) (n (srcloc-span l))))
            '()))
      '()))

;; An exception that only carries where it happened (a read or syntax error's place).
(struct exn:fail:located exn:fail (srclocs)
  #:property prop:exn:srclocs (lambda (e) (exn:fail:located-srclocs e)))

(define (owner-safe-exn e)
  (define message (safe-string (exn-message e)))
  (define marks (safe-marks e))
  (cond
    [(exn:fail:edom? e)
     (exn:fail:edom message marks (safe-string (exn:fail:edom-kind e) "lisp-error"))]
    [(exn:fail:read? e)
     ((cond [(exn:fail:read:eof? e) exn:fail:read:eof]
            [(exn:fail:read:non-char? e) exn:fail:read:non-char]
            [else exn:fail:read])
      message marks (safe-srclocs e))]
    [(exn:fail:syntax? e)
     (exn:fail:syntax message marks
                      (for/list ([l (in-list (safe-srclocs e))])
                        (datum->syntax #f 'form (vector (srcloc-source l) (srcloc-line l)
                                                        (srcloc-column l) (srcloc-position l)
                                                        (srcloc-span l)))))]
    [(exn:srclocs? e) (exn:fail:located message marks (safe-srclocs e))]
    [(exn:fail:contract:arity? e) (exn:fail:contract:arity message marks)]
    [(exn:fail:contract:divide-by-zero? e) (exn:fail:contract:divide-by-zero message marks)]
    [(exn:fail:contract:variable? e)
     (define id (exn:fail:contract:variable-id e))
     (exn:fail:contract:variable message marks (if (symbol? id) id 'unknown))]
    [(exn:fail:contract? e) (exn:fail:contract message marks)]
    [(exn:fail:filesystem:exists? e) (exn:fail:filesystem:exists message marks)]
    [(exn:fail:filesystem? e) (exn:fail:filesystem message marks)]
    [(exn:fail:network? e) (exn:fail:network message marks)]
    [(exn:fail:user? e) (exn:fail:user message marks)]
    [(exn:fail:unsupported? e) (exn:fail:unsupported message marks)]
    [(exn:fail:out-of-memory? e) (exn:fail:out-of-memory message marks)]
    [(exn:fail? e) (exn:fail message marks)]
    [else (exn message marks)]))

;; `v` as `~e` prints it, at most 1000 characters, or a placeholder if printing fails.
(define (described v)
  (with-handlers ([(lambda (x) (not (exn:break? x))) (lambda (x) "a value that does not print")])
    (define text (parameterize ([error-print-width 1000]) (format "~e" v)))
    (if (string? text) (string->immutable-string text) "a value")))

;; `v` itself when it holds nothing but immutable plain data (numbers, characters, symbols,
;; immutable strings, byte strings, paths, lists, immutable vectors, boxes and hash tables of
;; them, none impersonated, a front end's own plain values, procedures that run as their
;; package), else a copy with each mutable container copied (the package keeps no handle on
;; what the owner then reads, SEC-0090) and each other part replaced by its printed form.
;; Walks at most 100000 parts.
(define (plain-value v)
  (define budget 100000)
  (let walk ([v v])
    (set! budget (sub1 budget))
    (cond
      [(< budget 0) "..."]
      [(or (symbol? v) (number? v) (char? v) (boolean? v) (null? v) (void? v) (keyword? v)
           (eof-object? v) (path? v))
       v]
      [(string? v) (if (immutable? v) v (string-copy v))]
      [(bytes? v) (if (immutable? v) v (bytes-copy v))]
      [(pair? v)
       (define a (walk (car v)))
       (define d (walk (cdr v)))
       (if (and (eq? a (car v)) (eq? d (cdr v))) v (cons a d))]
      [(impersonator? v) (described v)]
      [(vector? v)
       (define items (for/list ([x (in-vector v)]) (walk x)))
       (if (and (immutable? v) (for/and ([x (in-list items)] [y (in-vector v)]) (eq? x y)))
           v
           (list->vector items))]
      [(box? v)
       (define x (walk (unbox v)))
       (if (and (immutable? v) (eq? x (unbox v))) v (box x))]
      [(hash? v)
       (define pairs (for/list ([(k x) (in-hash v)]) (cons (walk k) (walk x))))
       (cond
         [(and (immutable? v)
               (for/and ([p (in-list pairs)])
                 (eq? (hash-ref v (car p) (lambda () (gensym))) (cdr p))))
          v]
         [else
          (define copy (hash-copy-clear v))
          (cond
            [(immutable? copy)
             (for/fold ([h copy]) ([p (in-list pairs)]) (hash-set h (car p) (cdr p)))]
            [else
             (for ([p (in-list pairs)]) (hash-set! copy (car p) (cdr p)))
             copy])])]
      [(and (procedure? v) (procedure-principal v)) v]
      [(for/first ([t (in-list plain-types)] #:when ((car t) v)) t)
       => (lambda (t) ((cdr t) v walk))]
      [else (described v)])))

;; Make `path` (a file, or a directory) a guarded package without loading anything: its
;; guard holds code run with `call-as-package` under the returned name to the file's
;; directory (or the directory itself). Returns (values name inspector). The Elisp package
;; loader (elisp-lite/package.rkt) uses this; Racket packages use `load-package!`.
;; Refuse to load package `name` whose directory `dir` holds, at any depth outside `.git`,
;; a link whose target is outside it: the guard's check and the system call after it would
;; resolve the path twice, and the package could rename its own directories between them
;; (spec/security/broker.md#R42). At most `max-checked` entries are looked at; a directory
;; holding more is refused too.
(define max-checked 20000)
(define (check-no-links-out! name dir)
  (define d (real dir))
  (define seen 0)
  (for ([p (in-directory dir (lambda (p)
                               (define-values (_b n _d?) (split-path p))
                               (and (not (link-exists? p))
                                    (not (equal? (path->string n) ".git")))))])
    (set! seen (add1 seen))
    (when (> seen max-checked)
      (error 'load-package "~a: its directory holds more than ~a files to check" name max-checked))
    (when (link-exists? p)
      (define target (with-handlers ([exn:fail? (lambda (e) #f)]) (real p)))
      (unless (and target (path-under? target d))
        (error 'load-package "~a holds a link out of its directory: ~a" name
               (relative-string (path->directory-path dir) p))))))

(define (guard-package! path #:name [given-name #f] #:dir [given-dir #f])
  (define complete-path (complete path))
  (define own-dir
    (cond
      [given-dir (path->directory-path (complete given-dir))]
      [(directory-exists? complete-path) (path->directory-path complete-path)]
      [else (let-values ([(dir _name _dir?) (split-path complete-path)]) (complete dir))]))
  (define name (or given-name (source-file-string complete-path)))
  (check-no-links-out! name own-dir)
  (define inspector (make-inspector (current-code-inspector)))
  (hash-set! guarded-packages name
             (guarded own-dir '() '() (make-guard name own-dir) inspector))
  (values name inspector))

;; Principals that may not register anything (decision 0070).
(define confined-principals (make-hash))

;; Make `name` a guarded principal with no directory of its own, and confined: code run as
;; it (`call-as-package`) reads only the Racket installation's files, reaches nothing but
;; what the owner grants, and may not register. Returns its inspector.
(define (confine-principal! name)
  (unless (hash-ref guarded-packages name #f)
    (define inspector (make-inspector (current-code-inspector)))
    (hash-set! guarded-packages name (guarded #f '() '() (make-guard name #f) inspector))
    (hash-set! confined-principals name #t))
  (guarded-inspector (hash-ref guarded-packages name)))

(define (package-confined? name) (and name (hash-ref confined-principals name #f)))

;; Refuse `what` (a phrase: "define commands") to a confined principal.
(define (check-unconfined! what)
  (define name (current-package))
  (when (package-confined? name)
    (raise (exn:fail (format "~a may not ~a: it may query, edit and run commands, not leave code behind (decision 0070)"
                             name what)
                     (current-continuation-marks)))))

;; Load `file` as a guarded package. Its own modules are declared under its weaker
;; inspector; modules of the collections it requires are declared as usual. An Elisp file
;; (`.el`) or a directory is loaded by elisp-lite's package loader instead, under the same
;; guard (docs/design/decisions/elisp-lite.md C-15).
(define (load-package! file)
  (define path (complete file))
  (cond
    [(or (directory-exists? path) (regexp-match? #rx"[.]el$" (path->string path)))
     ((dynamic-require 'elisp-lite/package 'elisp-package-load) path)
     (source-file-string path)]
    [else
     (define-values (name _inspector) (guard-package! path))
     ;; Its modules are loaded by `guarded-loader`, which `call-guarded` makes current.
     (call-as-package name (lambda () (dynamic-require path #f)))
     name]))

;; The owner granted package `name` access of `kind` ('net or 'file) to `target`.
(define (grant-package! name kind target)
  (define g (hash-ref guarded-packages name #f))
  (when g
    (case kind
      [(net) (set-guarded-hosts! g (cons (string-downcase target) (guarded-hosts g)))]
      [(file) (set-guarded-dirs! g (cons (real target) (guarded-dirs g)))]
      [else (void)])))

;; ---------------------------------------------------------------------------------------------
;; Packages of use-package's store (protocol 12, decision 0065)
;;
;; The core fetched the package, the owner trusted its content, and the core sends the
;; digest of every file. Here:
;;   - before loading, every file below the package's directory must be one listed, with
;;     its digest, and every listed file must be there;
;;   - each file read as a module from there is hashed again as it is read and loaded from
;;     its source, never from a `compiled/` directory (the core did not check one);
;;   - the package is guarded as a `--package` file is, under the name it was declared as,
;;     with its own directory and the network and file grants sent.

;; directory (complete, as a directory path) -> (hash relative-path-string -> sha256)
(define store-dirs (make-hash))
;; directory -> package name
(define store-names (make-hash))

;; The use-package package whose directory holds `path`, or #f.
(define (store-dir-of path)
  (define p (complete path))
  (for/first ([d (in-hash-keys store-dirs)] #:when (path-under? p d)) d))

(define (store-package-name path)
  (define d (store-dir-of path))
  (and d (hash-ref store-names d #f)))

(define (relative-string dir path)
  (define d (explode-path dir))
  (define p (explode-path (complete path)))
  (string-join* (map path->string (list-tail p (length d)))))

(define (string-join* parts)
  (if (null? parts) "" (foldl (lambda (s acc) (string-append acc "/" s)) (car parts) (cdr parts))))

(define (file-digest path)
  (bytes->hex-string (call-with-input-file path sha256-bytes)))

(define (bytes-digest bytes)
  (bytes->hex-string (sha256-bytes (open-input-bytes bytes))))

;; Declare the module at `path` from `bytes`, its source as checked, never reading the
;; file again (SEC-0089: a file changed between the check and the read was loaded).
(define (load-module-from-bytes path bytes)
  (define in (open-input-bytes bytes))
  (port-count-lines! in)
  (define stx (with-module-reading-parameterization (lambda () (read-syntax path in))))
  (define form (check-module-form stx 'ignored path))
  (unless form (error 'load-package "~a is not a module" path))
  (parameterize ([current-module-declare-name (make-resolved-module-path (complete path))])
    (eval form)))

;; Check `path` (in package directory `dir`) against its listed digest; raise otherwise.
(define (check-store-file! dir path [digest (file-digest path)])
  (define rel (relative-string dir path))
  (define want (hash-ref (hash-ref store-dirs dir) rel #f))
  (unless want
    (error 'load-package "~a is not a file of the package the owner trusted; it is not loaded" rel))
  (unless (equal? want digest)
    (error 'load-package "~a changed after the owner trusted it; it is not loaded (package-install fetches it again)" rel)))

;; Elisp's loader reads its files itself: each file it reads from a store package's
;; directory is checked as it is read, against the bytes it then evaluates (decision 0084).
;; While an owner library loads, each file it reads must be one of those the owner approved,
;; with the digest he approved (spec/security/principals.md#R72).
(define elisp-guard-installed? #f)
(define (install-elisp-store-guard!)
  (unless elisp-guard-installed?
    (set! elisp-guard-installed? #t)
    ((dynamic-require 'elisp-lite/data 'set-elisp-source-check!)
     (lambda (path bytes)
       (define digest (bytes->hex-string (sha256-bytes (open-input-bytes bytes))))
       (define approved (current-owner-library-files))
       ;; Resolved only where an approval is to be checked: a guarded package's guard may
       ;; refuse the walk.
       (define key
         (and (or approved (pair? approved-library-dirs)) (path->string (real path))))
       ;; A file of an approved library's directory is checked whenever it is read (an
       ;; autoload firing, a `require` in a function body), not only while the library
       ;; loads (spec/security/principals.md#R93).
       (define in-approved-dir?
         (for/or ([dir (in-list (if key approved-library-dirs '()))])
           (and (>= (string-length key) (string-length dir))
                (string=? (substring key 0 (string-length dir)) dir))))
       (when (or approved in-approved-dir?)
         (define want (or (and approved (hash-ref approved key #f))
                          (hash-ref approved-library-files key #f)))
         (unless want
           (error 'elisp-package "~a is not part of the library you approved; it is not loaded (approve it first)" key))
         (unless (equal? want digest)
           (error 'elisp-package "~a changed after you approved it; it is not loaded (approve-library asks again)" key)))
       (define dir (store-dir-of path))
       (when dir
         (check-store-file! dir path digest))))))

;; The files of the owner library being loaded, path -> SHA-256, or #f.
(define current-owner-library-files (make-parameter #f))

;; Run `thunk`, loading an owner library whose approved files are `files`, `((PATH SHA) ...)`
;; (protocol 23's answer): every Elisp file read meanwhile is checked against them.
(define (call-with-owner-library files thunk)
  (install-elisp-store-guard!)
  (define table
    (for/hash ([f (in-list files)])
      (values (path->string (real (car f))) (cadr f))))
  ;; Registered for good, as a store directory is (R93): what the library reads later is
  ;; held to the same files and digests.
  (for ([(file sha) (in-hash table)])
    (hash-set! approved-library-files file sha)
    (define-values (dir _name _must-be-dir?) (split-path file))
    (define shown (path->string (path->directory-path dir)))
    (unless (member shown approved-library-dirs)
      (set! approved-library-dirs (cons shown approved-library-dirs))))
  (parameterize ([current-owner-library-files table])
    (thunk)))

;; Every file of an approved library, path -> SHA-256, and the directories they are in,
;; each ending in a separator: what the source check holds later reads to (R93).
(define approved-library-files (make-hash))
(define approved-library-dirs '())

;; Wrap the module loader once, so that every module read from a store package's directory,
;; now or later, is checked and read from source.
(define store-guard-installed? #f)
(define (install-store-guard!)
  (unless store-guard-installed?
    (set! store-guard-installed? #t)
    (define load/compiled (current-load/use-compiled))
    (define original (current-code-inspector))
    (define (loader path name)
       (define dir (store-dir-of path))
       (cond
         [dir
          ;; Read once: the bytes checked are the bytes loaded.
          (define bytes (file->bytes path))
          (check-store-file! dir path (bytes-digest bytes))
          ;; Outside the sandbox, only the languages that cannot name Racket (R103).
          (check-guarded-language! (hash-ref store-names dir) path bytes)
          (define-values (base _n _d) (split-path (complete path)))
          (define g (hash-ref guarded-packages (hash-ref store-names dir) #f))
          (parameterize ([current-load-relative-directory base]
                         [current-code-inspector
                          (if g (guarded-inspector g) (current-code-inspector))])
            (cond
              ;; A submodule asked for only if it is declared: the module is, from these
              ;; bytes, or is not to be loaded for it.
              [(and (pair? name) (not (car name))) (void)]
              [else (load-module-from-bytes path bytes)]))]
         ;; A module of the installation or the collections is declared as usual, under
         ;; the runtime's inspector, as `load-package!` declares them, whoever needs it
         ;; first; any other under the inspector of the code that loads it.
         [(installation-module? path)
          (check-library-for-guarded! path)
          (parameterize ([current-code-inspector original])
            (load/compiled path name))]
         [else (load/compiled path name)]))
    (set! base-loader loader)
    (current-load/use-compiled loader)))

;; Libraries of the installation that guarded code may not load (SEC-0092): declared with
;; the runtime's inspector, they reach the system through the FFI without asking the guard
;; (the GUI toolkit's clipboard, windows and events). Matched on the module's path.
(define guarded-denied-libraries
  #rx"/(racket/gui|mred|framework|mrlib|drracket|sgl|embedded-gui|gui-debugger)/")

(define (check-library-for-guarded! path)
  (define name (current-package))
  (when (and (package-guarded? name)
             (regexp-match? guarded-denied-libraries
                            (path->string (if (path? path) path (string->path path)))))
    (raise (exn:fail (format "~a: package ~a may not load ~a: the GUI libraries reach the clipboard and the screen without asking its guard"
                             'load name path)
                     (current-continuation-marks)))))

;; Whether `path` is a module of the Racket installation or the collections, and of no
;; package's directory.

(define (installation-module? path)
  (define p (parameterize ([current-security-guard runtime-guard]) (real path)))
  (and (for/or ([r (in-list readable-roots)]) (path-under? p r))
       (not (for/or ([g (in-hash-values guarded-packages)])
              (and (guarded-dir g)
                   (path-under? p (parameterize ([current-security-guard runtime-guard])
                                    (real (guarded-dir g)))))))))

;; Load the store package `name` from `dir`, `main` its file, `files` the (path sha256) of
;; every file, `grants` its (kind target) grants. Raises on any mismatch or load error.
;; With `#:owner? #t` (the owner's runtime, which the core sends only a package whose content
;; the owner approved to run as him, spec/security/principals.md#R70, R72) it is not
;; guarded: its code is the owner's, named `name`.
(define (load-store-package! name dir main files grants #:owner? [owner? #f])
  (install-store-guard!)
  (define d (path->directory-path (complete dir)))
  (define listed (make-hash))
  (for ([f (in-list files)]) (hash-set! listed (car f) (cadr f)))
  ;; Exactly the listed files, with their digests.
  (for ([p (in-directory d)]
        #:when (and (file-exists? p) (not (link-exists? p))))
    (define rel (relative-string d p))
    (unless (or (hash-ref listed rel #f)
                (regexp-match? #rx"^[.]git(/|$)" rel))
      (error 'load-package "~a: ~a is not a file of the package the owner trusted" name rel)))
  (for ([(rel sha) (in-hash listed)])
    (define p (build-path d rel))
    (unless (and (file-exists? p) (equal? sha (file-digest p)))
      (error 'load-package "~a: ~a is not as the owner trusted it" name rel)))
  (hash-set! store-dirs d listed)
  (hash-set! store-names d name)
  (define main-path (build-path d main))
  (unless owner?
    (guard-package! main-path #:name name #:dir d)
    (for ([g (in-list grants)])
      (grant-package! name (car g) (cadr g))))
  (cond
    [(and owner? (regexp-match? #rx"[.]el$" main))
     (install-elisp-store-guard!)
     ((dynamic-require 'elisp-lite/package 'elisp-package-load) main-path #:owner name)]
    [(regexp-match? #rx"[.]el$" main)
     (install-elisp-store-guard!)
     ((dynamic-require 'elisp-lite/package 'elisp-package-load) main-path #:name name)]
    [else
     (call-as-package name (lambda () (dynamic-require main-path #f)))])
  name)

;; ---------------------------------------------------------------------------------------------
;; use-package's #:config (decision 0082)
;;
;; An init file's `(use-package foo #:config ...)` leaves its code here; it runs, as the file
;; that declared it, once the runtime has loaded foo, which the core asks for only after the
;; owner trusted foo's content. A new runtime (`reload-init`) starts with none.

;; package name -> list of (principal . thunk), in the order they were declared
(define package-configs (make-hash))

(define (add-package-config! name thunk)
  (define principal (current-package))
  (hash-update! package-configs name (lambda (l) (append l (list (cons principal thunk)))) '()))

;; Run the #:config code of package `name`, once.
(define (run-package-configs! name)
  (define configs (hash-ref package-configs name '()))
  (hash-remove! package-configs name)
  (for ([c (in-list configs)])
    (call-as-package (car c) (cdr c))))
