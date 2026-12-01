#lang control
;;; private.example.rkt --- what private.rkt holds, with made-up values
;;
;; Copy this to private.rkt next to init.rkt and put your own values in. private.rkt is
;; in .gitignore: it holds where my servers and notes are, not secrets. Passwords never go
;; here; M-x bookmark-sync-set-password keeps them in the Keychain. edom checks
;; private.rkt like the other files (owned by me, not writable by others), and reads one
;; made after edom started at the next restart.

;;; Bookmarks synced with floccus (iPad, iPhone) over WebDAV (WV-0055). Off until set.
;; Same URL, user and file as the floccus account; add
;; (setopt edom-bookmark-sync-encrypted #t) if floccus has a passphrase.
(setopt edom-bookmark-sync-user "you")
(setopt edom-bookmark-sync-url "https://dav.example/bookmarks.xbel")

;;; Notes: my notes outside any helia project, and the author of the entries I make
;;; (helia-notes-new, capture, daily, todo).
(setopt edom-helia-default-root "~/notes")
(setopt edom-helia-author "you")
