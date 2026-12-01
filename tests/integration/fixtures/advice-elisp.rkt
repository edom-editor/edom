#lang elisp-lite
;;; Advice from Elisp on a name of the registry (decision 0185): a native command, which
;;; Elisp does not define, so the advice goes to the core.

(advice-add 'advtest-plain :after (lambda (&rest _) (insert "{el}")) '((name . el-after)))
