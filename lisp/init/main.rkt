#lang racket/base
;; Default init module loaded by the runtime. Each required module registers its commands and
;; key bindings as a side effect. It binds no `C-c` with a letter (those are the user's) and
;; needs nothing fetched; the example commands the tests load are in lisp/examples/
;; (decision 0129).

;; Remote control's eval runs in a runtime of its own (spec/security/principals.md#R71),
;; which loads remote-control.rkt; the owner's runtime does not.
(require "eval.rkt"            ; eval-region and describe-variable's Lisp half
         "page-commands.rkt")  ; control Lisp: zap-element, the page's headings, its outline
