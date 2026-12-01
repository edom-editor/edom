#lang racket/base
;; What edom's Elisp leaves out, and why (docs/design/decisions/elisp-lite.md C-22, C-23).
;;
;; A function the manual documents that elisp-lite does not provide is unbound, so `fboundp'
;; is honest and a call signals `void-function' as Emacs would; when the function is in this
;; table its message names the reason, e.g.
;;
;;   Symbol's function definition is void: posn-at-point (edom: pixel geometry ...)
;;
;; Some are out for good (C-22's list), others come in a later round of C-22. A supported
;; function used in a way edom does not support signals `edom-unsupported' (a child of
;; `error') with data (FUNCTION REASON). `edom-unsupported-reason' gives a reason to Elisp.

(require "core.rkt")

(provide (protect-out unsupported-reason unsupported-functions))

(define-error! 'edom-unsupported "Not supported by edom")

(define geometry "pixel geometry and redisplay internals belong to the core; Elisp sees none (C-22)")
(define window-system "window-system functions are out: the core owns the window (C-22)")
(define bytecode "no bytecode or native compilation: Elisp source compiles to closures (C-01, C-22)")
(define dump "dumping Emacs is out (C-22)")
(define undo "undo is the core's one log (invariant 3); the undo list and change groups are not data (C-22)")
(define recursive "recursive editing is out: input never waits on Lisp (invariant 5, C-22)")
(define server "the Emacs server is out; edom-ctl is edom's (C-22)")
(define tramp "TRAMP is out (C-22)")
(define url "url.el is out: network access needs a grant (C-22)")
(define auth "auth-source is out until it can be granted (C-22)")
(define processes "processes come in round 4 of C-22, through the capability broker")
(define minibuffer "reading from the minibuffer comes in round 4 of C-22")
(define keys "reading keys comes in rounds 3 and 4 of C-22 (input never waits on Lisp)")
(define timers "timers come in round 4 of C-22")
(define windows "windows and frames reach Lisp in round 4 of C-22")
(define overlays "overlays come in rounds 2 and 3 of C-22")
(define faces "face attributes come with the face registry in round 3 of C-22")
(define font-lock "fontification comes in round 3 of C-22")
(define syntax "syntax scanning (sexps, parse states) comes in round 2 of C-22")
(define abbrevs "expanding abbrevs comes in round 3 of C-22; abbrev tables are data now")
(define eieio "EIEIO and cl-generic come in round 5 of C-22")

(define unsupported-functions
  (for*/hasheq ([group (in-list
                        `((,geometry
                           posn-at-point posn-at-x-y posn-x-y posn-point posn-window posn-col-row
                           posn-area posn-object posn-image posn-string posn-timestamp
                           posn-actual-col-row posn-object-x-y posn-object-width-height
                           window-pixel-width window-pixel-height window-text-pixel-size
                           buffer-text-pixel-size string-pixel-width window-pixel-edges
                           window-inside-pixel-edges window-body-pixel-edges window-pixel-left
                           window-pixel-top window-line-height line-pixel-height
                           window-font-width window-font-height default-font-width
                           default-font-height frame-char-width frame-char-height
                           frame-pixel-width frame-pixel-height frame-text-width
                           frame-text-height window-fringes set-window-fringes fringe-columns
                           define-fringe-bitmap destroy-fringe-bitmap set-fringe-bitmap-face
                           fringe-bitmaps-at-pos window-margins set-window-margins
                           window-scroll-bars set-window-scroll-bars window-hscroll
                           set-window-hscroll window-vscroll set-window-vscroll
                           font-info font-at font-spec font-get query-font
                           move-to-window-line pos-visible-in-window-p coordinates-in-window-p
                           window-lines-pixel-dimensions image-size create-image
                           insert-image put-image find-image)
                          (,window-system
                           gui-get-selection gui-set-selection gui-select-text
                           x-display-pixel-width x-display-pixel-height x-popup-menu
                           x-popup-dialog x-get-selection x-set-selection x-focus-frame
                           x-show-tip x-hide-tip x-list-fonts x-family-fonts x-server-vendor
                           x-display-list ns-do-applescript ns-hide-emacs
                           ns-popup-font-panel)
                          (,bytecode
                           byte-compile-file byte-recompile-directory byte-recompile-file
                           batch-byte-compile byte-code make-byte-code disassemble
                           native-compile native-compile-async batch-native-compile
                           byte-compile-dest-file byte-optimize-form)
                          (,dump dump-emacs dump-emacs-portable pdumper-stats)
                          (,undo
                           primitive-undo prepare-change-group activate-change-group
                           accept-change-group cancel-change-group
                           undo-amalgamate-change-group undo-boundary undo undo-only undo-redo)
                          (,recursive recursive-edit exit-recursive-edit abort-recursive-edit
                                      top-level)
                          (,server server-start server-running-p server-eval-at server-edit
                                   server-force-delete)
                          (,url url-retrieve url-retrieve-synchronously url-copy-file
                                url-insert-file-contents url-http)
                          (,auth auth-source-search auth-source-forget auth-source-forget-all-cached
                                 auth-source-pick-first-password auth-source-user-and-password)
                          (,processes
                           make-process start-process start-file-process call-process
                           call-process-region process-file process-lines shell-command
                           shell-command-to-string async-shell-command make-pipe-process
                           make-network-process open-network-stream accept-process-output
                           process-send-string process-send-region process-send-eof
                           set-process-filter set-process-sentinel process-live-p
                           process-status process-exit-status get-process process-list
                           delete-process kill-process signal-process process-buffer
                           process-get process-put process-mark process-id)
                          (,minibuffer
                           read-from-minibuffer completing-read read-string read-buffer
                           read-file-name read-directory-name read-number read-passwd
                           read-regexp read-shell-command read-command read-variable
                           read-minibuffer eval-minibuffer completing-read-multiple
                           yes-or-no-p y-or-n-p exit-minibuffer)
                          (,keys
                           read-key read-event read-char read-char-exclusive
                           read-key-sequence read-key-sequence-vector read-char-choice
                           read-multiple-choice set-transient-map)
                          (,timers
                           run-with-timer run-with-idle-timer run-at-time cancel-timer
                           timer-activate timer-set-time timer-set-function current-idle-time
                           sit-for input-pending-p)
                          (,windows
                           selected-window window-buffer window-start window-end window-point
                           set-window-point set-window-start set-window-buffer display-buffer
                           pop-to-buffer switch-to-buffer switch-to-buffer-other-window
                           selected-frame frame-width frame-height window-width window-height
                           window-body-width window-body-height window-list next-window
                           previous-window other-window split-window delete-window
                           delete-other-windows window-live-p windowp get-buffer-window
                           get-buffer-window-list frame-parameter frame-parameters
                           modify-frame-parameters make-frame delete-frame frame-list
                           frame-live-p framep display-graphic-p window-system
                           window-dedicated-p set-window-dedicated-p fit-window-to-buffer
                           recenter window-configuration-to-register
                           current-window-configuration set-window-configuration
                           save-window-excursion quit-window bury-buffer)
                          (,overlays
                           make-overlay delete-overlay move-overlay overlay-put overlay-get
                           overlay-start overlay-end overlay-buffer overlay-properties
                           overlays-at overlays-in next-overlay-change
                           previous-overlay-change remove-overlays overlayp)
                          (,faces
                           face-attribute set-face-attribute face-foreground face-background
                           set-face-foreground set-face-background face-remap-add-relative
                           face-remap-remove-relative custom-set-faces face-spec-set
                           face-all-attributes internal-lisp-face-p color-values
                           color-defined-p)
                          (,font-lock
                           font-lock-mode global-font-lock-mode font-lock-ensure
                           font-lock-fontify-buffer font-lock-fontify-region
                           font-lock-unfontify-region font-lock-update jit-lock-register
                           jit-lock-unregister jit-lock-refontify font-lock-default-fontify-region
                           font-lock-refresh-defaults)
                          (,syntax
                           parse-partial-sexp scan-lists scan-sexps forward-sexp backward-sexp
                           forward-list backward-list up-list down-list backward-up-list
                           syntax-ppss syntax-ppss-flush-cache syntax-after
                           forward-comment skip-syntax-forward skip-syntax-backward
                           syntax-propertize matching-paren string-to-syntax
                           syntax-class-to-char)
                          (,abbrevs abbrev-mode expand-abbrev abbrev-insert)
                          (,eieio
                           defclass make-instance oref oset slot-value set-slot-value
                           cl-defgeneric cl-defmethod cl-call-next-method cl-next-method-p
                           eieio-oref eieio-oset object-of-class-p child-of-class-p
                           cl-generic-define-method)
                          ))]
               [sym (in-list (cdr group))])
    (values sym (car group))))

(define prefixes
  `(("x-" . ,window-system) ("ns-" . ,window-system) ("w32-" . ,window-system)
    ("pgtk-" . ,window-system) ("android-" . ,window-system) ("tramp-" . ,tramp)
    ("byte-compile-" . ,bytecode) ("native-comp-" . ,bytecode) ("comp-" . ,bytecode)))

;; What the owner's code hands a secret to is not a guarded package's to define while edom
;; leaves it out (SEC-0105).
(for ([s (in-list '(read-passwd password-read password-read-and-add password-cache-add))])
  (reserve-function! s))

;; The reason SYM is unsupported, or #f.
(define (unsupported-reason sym)
  (and (symbol? sym)
       (or (hash-ref unsupported-functions sym #f)
           (let ([name (symbol->string sym)])
             (for/first ([p (in-list prefixes)]
                         #:when (and (> (string-length name) (string-length (car p)))
                                     (string=? (substring name 0 (string-length (car p))) (car p))))
               (cdr p))))))

(set-box! unsupported-reason-of unsupported-reason)

(defprim (edom-unsupported-reason sym) (or (unsupported-reason sym) '()))
