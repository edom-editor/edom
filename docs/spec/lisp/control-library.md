# The control Lisp's library

## 1. Scope

This file specifies every function, macro and variable a `#lang control` module sees beyond the
language itself: what each takes and answers, the errors it raises, and which message of the
core <-> Lisp protocol it uses. The bindings are those of the `provide` form of
`lisp/control/main.rkt`, with the editor-free functions coming from `lisp/control/library.rkt`
and the runtime's contract `lisp/runtime/api.rkt`.

It does not cover:

- The language: the reader, `#lang control`, truth (`nil`, `t`, `#f`, `'()`), `define`, the
  conditionals, `error`, `user-error`, `condition-case`, `require`, which Racket names are
  re-exported or shadowed, and the directives of `format` and `message`. These are in
  [control-language.md](control-language.md). This file lists those names only in section 3.25.
- The runtime process, invokes, budgets, cancellation, threads and the guard's mechanism:
  [runtime.md](runtime.md). This file says only which principal a function acts as.
- `use-package`, `define-package`'s place in the registry, package enabling, the store and
  the lock file: [packages.md](../packages-system/packages.md). This file covers what the forms
  check and send.
- Elisp: [elisp-lite.md](elisp-lite.md). `elisp-package` is covered here only as a control Lisp
  form.
- The wire format of each message: [docs/reference/protocol.md](../../reference/protocol.md)
  (version 20) is normative. A message is cited here as `protocol §7 bind-key`.

## 2. Terms

- **Position**: a 1-based character index into the current buffer's text, as Emacs's
  (decision 0130). Position 1 is before the first character; `(point-max)` is one more than
  the buffer's length in characters (Unicode scalar values). A range START..END holds the
  characters from START up to, not including, END.
- **Offset**: a 0-based character index, as the runtime's API and the protocol count. The
  library converts at its boundary: offset = position - 1.
- **String index**: a 0-based character index into a Lisp string (Emacs's string positions).
- **Current buffer**: the buffer the buffer API reads and edits. In an invoke it is the
  invoke's buffer unless `with-current-buffer` or `with-temp-buffer` changed it.
- **Core buffer**: a buffer owned by the core, reached through the invoke's backends.
- **Lisp buffer**: a buffer kept by the runtime itself as a string (`with-temp-buffer`, and
  tests' `make-string-buffer`). Queries about it are answered in the runtime by
  `lisp/control/text.rkt`.
- **Tree backend**, **core backend**, **process backend**, **minibuffer reader**: what the
  runtime supplies to code running in an invoke or a hook's run (runtime.md). A function that
  needs one and finds none raises (R86, R73).
- **Match data**: what the last successful match found: a vector of groups, each `(START .
  END)` or #f for a group that did not take part.
- **Setting generation**: a counter the runtime increases after every `run-command`, every
  prompt answered, and every `setting` notification (`settings-may-have-changed!`).
- **Principal**: the package (or the owner) the running code acts as; `current-package`.
  A **guarded** principal runs under a security guard; a **confined** one (remote control,
  decision 0070) may not leave code behind.
- **Contract error**: a Racket `exn:fail:contract` raised by `raise-argument-error` or
  `raise-arguments-error`; its message begins with the function's name.

## 3. Interface

Each table gives the call as written, what it answers, and the protocol message it uses
("-" for none: answered in the runtime). Defaults in brackets are Emacs's optional arguments;
`#f` and `'()` are both accepted as "not given" for them unless said.

### 3.1 Commands and invocation

| Form | Answers | Protocol |
|---|---|---|
| `(define-command NAME [#:effect C] ["doc"] BODY ...+)` | binds NAME to a command value | §7 define-command |
| `(define-command (NAME ARG ...) [#:effect C] [#:interactive SPEC] ["doc"] BODY ...+)` | same | §7 define-command |
| `(run-command CMD ARG ... [#:prefix-arg N] [#:buffer ID])` | the command's value | §7 run-command |
| `(define-function (NAME ARG ...) [#:effect C] ["doc"] BODY ...+)` | binds NAME to a procedure; a function of the export registry (decision 0184) | §7 define-function |
| `(funcall F ARG ...)` | F's value: a procedure, or the registry's function a symbol or string names | §7 call |
| `(NAME ARG ...)`, NAME bound by nothing here | the registry's function NAME's value, or `NAME: unbound identifier` when the call runs | §7 call |
| `(command? V)` | whether V is a command value | - |
| `(command-name C)` | C's name, a string | - |
| `(prefix-arg)` | the invoke's numeric prefix argument, or #f | - |
| `(prefix-numeric-value [ARG])` | ARG (default `(prefix-arg)`), or 1 for #f | - |
| `(invoke-args)` | the invoke's argument list; `'()` when a key ran it | - |

### 3.2 Keys

| Form | Effect | Protocol |
|---|---|---|
| `(keymap-set KEYMAP KEY CMD)` | bind; CMD #f unbinds | §7 bind-key, unbind-key |
| `(keymap-unset KEYMAP KEY)` | unbind | §7 unbind-key |
| `(define-keys KEYMAP KEY CMD ...)` | bind each pair | §7 bind-key, unbind-key |
| `(keymap-label KEYMAP KEY LABEL)` | which-key name; #f removes | §7 label-key |
| `(leader KEY CMD [LABEL])` | bind `SPC KEY` in `evil-leader` | §7 bind-key, unbind-key |
| `(leader-unset KEY)` | unbind `SPC KEY` in `evil-leader` | §7 unbind-key |
| `(leader-group KEY LABEL)` | name the prefix `SPC KEY` | §7 label-key |
| `(localleader KEYMAP KEY CMD [LABEL])` | bind in `KEYMAP/localleader` | §7 bind-key, unbind-key |
| `(evil-define-key STATE KEYMAP KEY CMD ...)` | bind in KEYMAP's layers for STATE | §7 bind-key, unbind-key |

KEYMAP and CMD are syntax: see R61 and R62. KEY is a string in the key syntax of protocol §10.

### 3.3 Settings and variables

| Form | Answers | Protocol |
|---|---|---|
| `(setopt NAME VALUE ...)` | void | §7 run-command `package-set` |
| `(setq-local NAME VALUE)` | void | §7 run-command `setq-local` |
| `(define-setting NAME DEFAULT ["doc"] [#:type T] [#:local? B])` | binds NAME to the setting's value | §7 define-setting |
| `(symbol-value 'NAME)` | the setting's value, else the variable's | §7 query `setting`, `setting-type` |
| `(add-to-list 'NAME ELEMENT [APPEND])` | void | §7 query `setting`; run-command `package-set` |

### 3.4 The echo area and progress

| Form | Answers | Protocol |
|---|---|---|
| `(message FMT ARG ...)` | the text, or #f for `(message nil)` | §7 message |
| `(make-progress-reporter MSG [MIN MAX CURRENT] . _)` | a reporter | run-command `progress-reporter-update` |
| `(progress-reporter-update R [VALUE SUFFIX])` | void | run-command `progress-reporter-update` |
| `(progress-reporter-done R)` | void | run-command `progress-reporter-done` |

### 3.5 Prompts and the region

All prompts use §7 read-from-minibuffer (versions 14 and 15).

| Form | Answers |
|---|---|
| `(read-string PROMPT [INITIAL HISTORY DEFAULT])` | a string |
| `(completing-read PROMPT COLLECTION [PREDICATE REQUIRE-MATCH INITIAL HISTORY DEFAULT] [#:category C])` | a string |
| `(y-or-n-p PROMPT)` | #t or #f |
| `(yes-or-no-p PROMPT)` | #t or #f |
| `(read-number PROMPT [DEFAULT])` | a number |
| `(read-passwd PROMPT [CONFIRM DEFAULT])` | a string |
| `(read-file-name PROMPT [DIR DEFAULT MUSTMATCH INITIAL] [#:history H])` | an absolute path string |
| `(read-directory-name PROMPT [DIR DEFAULT MUSTMATCH INITIAL] [#:history H])` | an absolute path string |
| `(read-char [PROMPT])` | a character |
| `(read-buffer PROMPT [DEFAULT REQUIRE-MATCH])` | a buffer's name |
| `(region-beginning)`, `(region-end)` | a position (§7 query `region`) |
| `(use-region-p)`, `(region-active-p)` | #t or #f (§7 query `region`) |

`condition-case` and `error-message-string` are the language's (control-language.md);
the condition a prompt left with C-g signals is `quit` (R73).

### 3.6 The buffer and positions

| Form | Answers | Protocol |
|---|---|---|
| `(point)` | point | §7 query `point` (or tracked locally) |
| `(point-min)` | 1 | - |
| `(point-max)` | the end | §7 query `point-max` (or tracked) |
| `(goto-char P)` | P | §7 ops `set-point` |
| `(insert S-OR-C ...)` | void | §7 ops `insert` |
| `(delete-region A B)` | void | §7 ops `delete` |
| `(buffer-substring A B)` | a string | §7 query `buffer-substring` (or a cached piece) |
| `(buffer-string)` | the whole text | as `buffer-substring` |
| `(char-after [P])`, `(char-before [P])` | a character or #f | §7 query `char-after` (or a cached piece) |
| `(get-text-property P PROP)` | the value, a string, or #f | §7 query `text-property` |
| `(word-char? C)` | whether C is a letter or a digit | - |
| `(word-at [P])` | `(START END TEXT)` or #f | §7 query `buffer-substring`, `point-max` |
| `(scan-forward PRED [P])`, `(scan-backward PRED [P])` | a position | as `word-at` |

How reads are batched and cached (decision 0064) is runtime.md's.

### 3.7 Buffers

| Form | Answers | Protocol |
|---|---|---|
| `(with-current-buffer BUFFER BODY ...)` | BODY's value | the runtime's buffer switcher (runtime.md) |
| `(save-excursion BODY ...)` | BODY's value | §7 ops `set-point` |
| `(with-temp-buffer BODY ...)` | BODY's value | - |
| `(command-buffer)` | a buffer id | - |
| `(create-buffer NAME [TEXT] [#:show? B])` | the new buffer's id | §7 create-buffer |
| `(buffer-list)` | `((ID . NAME) ...)`, creation order | §7 query `buffers` |
| `(buffer-name [ID])` | a name or #f | §7 query `buffers` |
| `(switch-to-buffer ID-OR-NAME)` | void | run-command `switch-to-buffer` |
| `(kill-buffer ID-OR-NAME)` | void | run-command `kill-buffer` |
| `(current-buffer-id)` | the invoke's buffer id | - |

### 3.8 The tree

| Form | Answers | Protocol |
|---|---|---|
| `(command-focus)` | the node focused when the command was invoked | - |
| `(focused-node)` | the node focused now | query `focus` |
| `(buffer-document)` | the buffer's `document` element | query `document` |
| `(buffer-revision)` | the buffer's revision | query `rev` |
| `(buffer-position)` | point as `(NODE . OFFSET)` | query `position` |
| `(buffer-position-at P)` | position P as `(NODE . OFFSET)` | query `position-at` |
| `(buffer-offset-of NODE OFFSET)` | the position, or #f when not in this buffer | query `offset-of` |
| `(set-buffer-position NODE OFFSET)` | void | ops `set-position` |
| `(node-kind N)`, `(node-tag N)`, `(node-role N)`, `(node-authority N)`, `(node-parent N)`, `(node-children N)`, `(node-attributes N)`, `(node-attribute N NAME)` | fields of query `node` | query `node` |
| `(node-text N)` | the text projection | query `text` |
| `(element-by-id ROOT ID)` | a node id or #f | query `element-by-id` |
| `(node-insert! PARENT INDEX CONTENT)` | the new node's id | ops (insert now) |
| `(node-remove! N)`, `(node-move! N PARENT INDEX)`, `(node-set-attribute! N NAME VALUE)` | void | ops `remove-node`, `move-node`, `set-attr` |
| `(elements-by-role ROLE [ROOT] [#:attributes NAMES])`, `(elements-by-tag TAG [ROOT] [#:attributes NAMES])` | a list of elements | query `elements` |
| `(element-id E)`, `(element-tag E)`, `(element-role E)`, `(element-start E)`, `(element-attributes E)`, `(element-attribute E NAME)` | an element's fields | - |

Node offsets in `(NODE . OFFSET)` are the tree's, from 0; only `buffer-position-at`'s
argument, `buffer-offset-of`'s answer and `element-start` are 1-based positions.

### 3.9 Searching and regular expressions

| Form | Answers | Protocol (core buffer) |
|---|---|---|
| `(re-search-forward RE [BOUND NOERROR COUNT])`, `(re-search-backward ...)` | point, or #f | query `search` |
| `(search-forward STR [BOUND NOERROR COUNT])`, `(search-backward ...)` | point, or #f | query `search` |
| `(looking-at RE)`, `(looking-at-p RE)` | #t or #f | query `looking-at` |
| `(looking-back RE [LIMIT GREEDY])` | #t or #f | query `looking-back` |
| `(string-match RE STRING [START])`, `(string-match-p RE STRING [START])` | a string index or #f | - (query `setting` for case-fold-search) |
| `(replace-regexp-in-string RE REP STRING [FIXEDCASE LITERAL SUBEXP START])` | a string | - |
| `(match-beginning N)`, `(match-end N)` | from the match data, or #f | - |
| `(match-data)` | `(S0 E0 S1 E1 ...)` | - |
| `(match-string N [STRING])` | a string or #f | - (buffer: as `buffer-substring`) |
| `(replace-match NEW [FIXEDCASE LITERAL STRING SUBEXP])` | a string (with STRING), else #f | ops `delete`, `insert` |
| `(regexp-quote S)` | S with `[ * . \ ? + ^ $` backslashed | - |

In a Lisp buffer every query is answered by `text.rkt` instead of the core.

### 3.10 Lines

| Form | Answers | Protocol |
|---|---|---|
| `(forward-line [N])` | the shortage | query `forward-line`; ops `set-point` |
| `(line-beginning-position [N])`, `(line-end-position [N])` | a position | query `forward-line`, `line-end` |
| `(beginning-of-line [N])`, `(end-of-line [N])` | #f | as above, then `set-point` |
| `(line-number-at-pos [P ABSOLUTE])` | a line number from 1 | query `line-number` |
| `(count-lines START END [IGNORE-INVISIBLE])` | a count | query `count-lines` |
| `(bolp)`, `(eolp)`, `(bobp)`, `(eobp)` | #t or #f | as `char-before`, `char-after`, `point`, `point-max` |

### 3.11 Text properties, faces and overlays

| Form | Answers | Protocol |
|---|---|---|
| `(put-text-property START END PROP VALUE [OBJECT])` | #f | ops `set-prop` |
| `(remove-text-properties START END PROPS [OBJECT])` | #t | ops `set-prop` |
| `(add-face-text-property START END FACE [APPENDP OBJECT])` | #f | ops `set-prop` |
| `(defface FACE SPEC DOC ...)` | FACE (a symbol) | §7 define-face |
| `(make-overlay START END [BUFFER FRONT-ADVANCE REAR-ADVANCE])` | an overlay | run-command `overlay-make` |
| `(move-overlay O START END [BUFFER])` | O | run-command `overlay-make`, `overlay-face`, `overlay-after-string` |
| `(overlay-put O PROP VALUE)` | VALUE | run-command `overlay-face`, `overlay-after-string` |
| `(overlay-get O PROP)` | the value or #f | - |
| `(delete-overlay O)` | #f | run-command `overlay-delete` |
| `(overlay-start O)`, `(overlay-end O)` | a position or #f | query `overlay` |
| `(overlayp V)` | whether V is an overlay | - |

### 3.12 Files and the environment

| Form | Answers |
|---|---|
| `(file-exists-p NAME)`, `(file-directory-p NAME)`, `(file-regular-p NAME)`, `(file-readable-p NAME)` | #t or #f |
| `(directory-files DIR [FULL MATCH NOSORT])` | a list of names |
| `(insert-file-contents FILE [VISIT BEG END REPLACE])` | `(ABSOLUTE-FILE CHARACTERS)` |
| `(getenv NAME)` | a string or #f |
| `(expand-file-name NAME [DIR])`, `(file-name-directory N)`, `(file-name-nondirectory N)`, `(file-name-extension N [PERIOD])`, `(file-name-sans-extension N)`, `(file-name-as-directory N)`, `(directory-file-name N)`, `(file-name-absolute-p N)`, `(abbreviate-file-name N)`, `(file-remote-p F [ID CONNECTED])`, `(file-local-name F)` | strings (no file is read; nothing connects: spec/platform/remote-files.md §3.4) |

None of these uses the protocol; a guarded principal's refusal sends §7 access-refused (R34).

### 3.13 Timers

| Form | Answers | Protocol |
|---|---|---|
| `(run-with-timer SECS REPEAT F ARG ...)` | a timer | §7 subscribe `timer-event-handler`; run-command `timer-start` |
| `(run-with-idle-timer SECS REPEAT F ARG ...)` | a timer | same, IDLE #t |
| `(cancel-timer T)` | #f | run-command `timer-cancel`; §7 unsubscribe |
| `(timerp V)` | whether V is a timer | - |

### 3.14 Hooks and transactions

| Form | Answers | Protocol |
|---|---|---|
| `(add-hook HOOK F [DEPTH LOCAL] [#:local? B])` | void | §7 subscribe |
| `(remove-hook HOOK F [LOCAL] [#:local? B])` | #t if it was there, else #f | §7 unsubscribe |
| `(hook-functions HOOK [#:local? B])` | the functions, first added first | - |
| `(define-hook NAME ["doc"] [#:args (ARG ...)] [#:owner-only? B])` | void | §7 define-hook |
| `(run-hooks HOOK ...)`, `(run-hook-with-args HOOK ARG ...)` | void, once the run is queued | §7 run-hook |
| `(provide-service SERVICE FUNCTION)` | void | §7 provide-service |
| `(service-set SERVICE BUFFER VALUE)` | void | §7 service-set |
| `(function NAME)`, `#'NAME` | a function this Lisp defines, else the symbol NAME | - |
| `(transaction? V)` and `transaction-buffer`, `-revision`, `-source`, `-changes`, `-kind`, `-tree` | a transaction's fields (§6 hook) | - |

### 3.15 Modes

| Form | Effect | Protocol |
|---|---|---|
| `(define-minor-mode NAME "doc" [#:global G] [#:lighter L] [#:keymap K] [#:init-value V] [#:after-hook FORM] BODY ...)` | declares a minor mode | §7 define-mode; bind-key; subscribe |
| `(define-derived-mode NAME PARENT ["Name" "doc" \| "doc"] [#:lighter L] [#:keymap K] BODY ...)` | declares a major mode | §7 define-derived-mode |
| `major-mode` | the current buffer's major mode, a symbol, or #f | query `major-mode` |
| `(derived-mode-p MODE ...)` | the first MODE the buffer's mode is or derives from, or #f | query `major-mode` |
| `NAME-mode`, `(NAME-mode [ARG])` | whether on; run it | query `setting`; run-command NAME or `package-set` |

### 3.16 Advice

| Form | Answers | Protocol |
|---|---|---|
| `(advice-add NAME HOW F [PROPS])` | void | §7 advise (command target) |
| `(advice-remove NAME F)` | #t if it was there, else #f | §7 unadvise (command target) |
| `(advice-member-p F NAME)` | #t or #f | - |
| `(advice-mapc F NAME)` | void | - |

### 3.17 Packages

| Form | Effect | Protocol |
|---|---|---|
| `(define-package NAME [#:version V] [#:description D] [#:depends (DEP ...)])` | declares the loading file a package | §7 define-package |
| `(use-package NAME #:KEYWORD ...)` | declares or configures a package | run-command `use-package-declare`, `package-set` (packages.md) |
| `(package-enable NAME)`, `(package-disable NAME)` | void | run-command `package-enable`, `package-disable` |
| `(packages)` | `((NAME KIND VERSION ENABLED? ((KEY VALUE) ...)) ...)` | §7 query `packages` |
| `(elisp-package PATH [#:allow FNS] [#:effects ((CMD . CLASS) ...)] [#:strict? B])` | loads an Elisp library as a guarded package | as elisp-lite.md |

### 3.18 Processes

| Form | Answers | Protocol |
|---|---|---|
| `(start-process PROGRAM [#:args L] [#:directory D] [#:environment ((K . V) ...)] [#:on-output F] [#:on-exit F] [#:buffer ID] [#:lines? B])` | a process id | §7 process-start |
| `(process-send-string ID TEXT)` | void | §7 process-send |
| `(process-send-eof ID)` | void | §7 process-close |
| `(kill-process ID)` | void | §7 process-kill |

### 3.19 Numbers

Emacs's, from `library.rkt`: `/`, `%`, `mod`, `1+`, `1-`, `floor`, `ceiling`, `round`,
`truncate` (each `[DIVISOR]` for the four rounders), `float`, `expt`, `sqrt`, `exp`, `log`,
`random`, `natnump`, `cl-plusp`, `cl-minusp`, `cl-evenp`, `cl-oddp`. Racket's `+ - * quotient
remainder modulo = < <= > >= min max abs add1 sub1 zero? positive? negative? even? odd? number?
integer?` are re-exported as they are.

### 3.20 Hash tables

`(make-hash-table [:test T] ...)`, `(gethash KEY TABLE [DEFAULT])`, `(puthash KEY VALUE
TABLE)`, `(remhash KEY TABLE)`, `(clrhash TABLE)`, `(maphash F TABLE)`, `(hash-table-count
TABLE)`, `(hash-table-p V)`, `(hash-table-keys TABLE)`, `(hash-table-values TABLE)`.

### 3.21 Sequences, lists and vectors

Emacs's: `length`, `reverse`, `sort`, `elt` (lists, vectors, strings); `nth`, `nthcdr`,
`number-sequence`; `vector`, `make-vector`, `vectorp`, `aref`, `aset`, `vconcat`; `seq-filter`,
`seq-remove`, `seq-map`, `seq-mapn`, `seq-reduce`, `seq-find`, `seq-some`, `seq-every-p`,
`seq-uniq`, `seq-take`, `seq-drop`, `seq-contains-p`, `seq-position`, `seq-elt`, `seq-length`,
`seq-empty-p`, `seq-count`. Racket's `list cons car cdr first second third rest last null? pair?
list? append list-ref member assoc map for-each foldl apply match` and the language's `filter`
and `null` (control-language.md).

### 3.22 Strings

Emacs's: `concat`, `substring-no-properties`, `split-string`, `string-to-number`,
`number-to-string`, `upcase`, `downcase`, `capitalize`, `string-empty-p`, `string-blank-p`,
`string-trim-left`, `string-trim-right`, `regexp-quote`, and `format` (control-language.md).
Racket's `string? string-length string-ref substring string-append string string=? string<?
string-upcase string-downcase string-titlecase string-trim string-split string-join
string-prefix? string-suffix? string->number number->string string->list list->string char?
char=? char-upcase char-downcase char-alphabetic? char-numeric? char-whitespace?
char-upper-case? char-lower-case?` are re-exported as they are.

### 3.26 Builds, location lists and a document's files (decision 0191)

Each runs a native command of the core's (`core/src/lisp_library.rs`) with `run-command`
and answers its value. BUFFER is an id or a name, the current buffer when not given.

| Form | Answers | Native command |
|---|---|---|
| `(compilation-start PROGRAM ARGS [#:name N] [#:directory D] [#:code-from D] [#:timeout S] [#:cap C] [#:progress M] [#:show? B] [#:streams 'merged\|'output-then-error] [#:on-exit F])` | #t | `compilation-run`; §7 subscribe `compilation-handle-exit` |
| `(compilation-kill NAME)` | whether a run of NAME ran | `compilation-kill` |
| `(compilation-show NAME)` | the run's buffer | `compilation-show` |
| `(compilation-output NAME)` | what the run printed, a string | `compilation-output` |
| `(next-error-set-locations ((FILE LINE SEVERITY MESSAGE) ...))`, `(next-error-clear-locations)` | #t | `next-error-set-locations`, `-clear-locations` |
| `(next-error-locations-p)` | #t or #f | `next-error-locations-p` |
| `(next-error-next-location [BACKWARD])` | the index visited, or nil | `next-error-next-location` |
| `(next-error-goto-location N)` | #t | `next-error-goto-location` |
| `(next-error-list-buffer NAME MODE ((TEXT INDEX) ...))` | the buffer | `next-error-list-buffer` |
| `(file-local-variables-alist [BUFFER])` | `((NAME . VALUE) ...)` | `file-local-variables-alist` |
| `(buffer-file-name [BUFFER])`, `(buffer-modified-p [BUFFER])` | a file name or #f; #t or #f | `buffer-file-name`, `buffer-modified-p` |
| `(get-file-buffer FILE)`, `(find-file-noselect FILE)` | a buffer or #f; a buffer | `get-file-buffer`, `find-file-noselect` |
| `(file-truename FILE)` | a file name | `file-truename` |
| `(executable-find COMMAND [REMOTE])` | a file name or #f | `executable-find` |
| `(minibuffer-contents)` | the input of this code's open prompt, or #f | `minibuffer-contents` |
| `(minibuffer-set-candidates CANDIDATES)` | whether its open prompt took them | `minibuffer-set-candidates` |
| `(project-current [MAYBE-PROMPT DIRECTORY])`, `(project-root PROJECT)` | a project (its root, a directory name) or #f; the root | `project-current` |
| `(trusted-or-ask DIRECTORY REASON [WHAT])` | #t or #f | `trusted-or-ask` |
| `(display-buffer BUFFER [ACTION] [#:beside OTHER])`, `(pop-to-buffer BUFFER)` | #t | `display-buffer` |
| `(pdf-sync-forward BUFFER FILE LINE)` | #t | `pdf-sync-forward` |
| `(string-search NEEDLE HAYSTACK [START])`, `(plist-get PLIST PROP)` | an index or nil; the value or nil | - |

`define-function` takes Emacs's `&optional` and `&rest` in its parameters (R145).

### 3.23 Rust API

None: the library is Lisp. The core's side of the version 17 queries is
`core/src/lisp_text.rs`; the native commands this library runs are the core's.

### 3.24 Settings this library reads

| Setting | Type | Default | Who sets it |
|---|---|---|---|
| `case-fold-search` | bool, a buffer may have its own | #t | the owner (`setopt`, `setq-local`), any package |

### 3.25 Names of the language

Listed for completeness and specified in control-language.md: `#%module-begin`, `#%app`,
`#%top`, `#%datum`, `#%top-interaction`, `require`, `define`, `if`, `when`, `unless`, `cond`,
`and`, `or`, `not`, `null`, `filter`, `nil`, `t`, `while`, `lambda`, `λ`, `let`, `let*`, `letrec`,
`else`, `begin`, `set!`, `quote`, `quasiquote`, `unquote`, `unquote-splicing`, `syntax`
(`#'`), `error`, `user-error`, `void`, `equal?`, `eq?`, `format`, `condition-case`,
`error-message-string`.

## 4. Behaviour

### Positions and the buffer

- **R1** Every position a function of this library takes or answers for the current buffer
  MUST be 1-based: position P is offset P - 1 on the wire. `(point-min)` MUST be 1 and
  `(point-max)` MUST be one more than the buffer's length in characters.
- **R2** A position argument MUST be an exact positive integer, else a contract error saying
  "a position (an exact positive integer, 1 the buffer's start)". `delete-region`,
  `buffer-substring`, `get-text-property`, `line-number-at-pos`, `count-lines`,
  `put-text-property`, `make-overlay`, `word-at`, `scan-forward`, `scan-backward` and
  `buffer-position-at` MUST also refuse a position greater than `(point-max)` with a contract
  error whose message contains "args out of range" and names `point-min` and `point-max`.
- **R3** `goto-char` MUST move point to `(min P (point-max))` and answer P as given.
- **R4** A range given as two positions MAY be in either order; equal positions are the empty
  range: `delete-region` sends nothing and `buffer-substring` answers `""`.
- **R5** `insert` MUST concatenate its arguments (strings, and characters as one-character
  strings), insert the result at point and leave point after it. Any other argument is a
  contract error. An empty result sends nothing. It answers `(void)`.
- **R6** `(char-after P)` MUST answer #f for `P >= (point-max)`; `(char-before P)` MUST
  answer #f for `P = 1` and for `P > (point-max)`. P defaults to point.
- **R7** `word-char?` MUST be true exactly of characters for which Racket's
  `char-alphabetic?` or `char-numeric?` holds, and of combining marks (general categories
  `Mn`, `Mc`, `Me`), as elisp-lite's syntax table has them. `(word-at P)` MUST answer the maximal run of
  word characters containing P or ending at P, else the next run after P, as `(START END
  TEXT)`, or #f when there is none. `(scan-forward PRED P)` MUST answer the first position
  at or after P whose character PRED is not true of (#f and `'()` being false), or
  `(point-max)`; `(scan-backward PRED P)` the smallest position Q <= P such that PRED is
  true of every character from Q up to P.
- **R8** `word-at` and the scans MUST read the text through a window of 128 characters
  either side of P, read with one `buffer-substring`, and widen it (the step doubling each
  time) only when the scan leaves it.

### Buffers

- **R9** `with-current-buffer` MUST take a buffer id (an exact non-negative integer) or a
  name; a name no buffer has is `exn:fail:user` "with-current-buffer: no buffer named
  "NAME""; any other value is a contract error. It needs a connection to the core: without
  one it raises "with-current-buffer: no connection to the core".
- **R10** `save-excursion` MUST record point in a marker, run BODY, and then set point of
  the buffer that was current to the marker's position, also when BODY raises. The marker
  MUST move with the edits made through that buffer's backend: an insertion strictly before
  it moves it forward by the inserted length, an insertion at it leaves it, a deletion
  containing it moves it to the deletion's start. Edits made by commands BODY runs with
  `run-command` MUST NOT move it.
- **R11** `with-temp-buffer` MUST run BODY with a new empty Lisp buffer current and answer
  BODY's value. Nothing about that buffer is sent to the core. In it searches, lines and
  `insert-file-contents` work (R18 to R30); `put-text-property` and its kin do nothing; there
  is no undo.
- **R12** `create-buffer` MUST answer the new buffer's id; the core names it NAME, or
  `NAME<2>`, `NAME<3>`... when the name is taken (protocol §7 create-buffer). With `#:show?`
  true it MUST become `(command-buffer)`. `switch-to-buffer` MUST run the core's
  `switch-to-buffer` with the buffer's id and make it `(command-buffer)`; a name no buffer
  has is `exn:fail` "switch-to-buffer: no buffer named "NAME"". `kill-buffer` MUST run the
  core's `kill-buffer` with the buffer's name; an id no buffer has is `exn:fail`
  "kill-buffer: no buffer ID". `buffer-name` MUST answer #f for an id no buffer has.
- **R13** The tree functions (3.8) and `current-buffer-id`, `buffer-list`, `buffer-name`
  MUST raise `exn:fail` "WHO: no connection to the core's tree" when there is no tree
  backend. Tree edits MUST be queued in the same `ops` batches as the command's text edits,
  so they are one transaction and one undo step with them. `node-insert!` sends its batch at
  once and answers the new node's id.
- **R14** `elements-by-role` and `elements-by-tag` MUST follow the `elements` query's cursor
  until it is exhausted and answer every element in document order; ROOT #f is the
  document of the command's buffer. `element-start` MUST be a 1-based position, or #f when
  the element has no text in the command's buffer.

### Regular expressions and the match data

- **R15** Regexps MUST be Emacs's syntax (Emacs Lisp Reference Manual, "Syntax of Regular
  Expressions"). `^` is an anchor only at the start of the regexp or after `\(` or `\|`,
  and `$` only at the end or before `\)` or `\|`; elsewhere each is literal. Both match at
  line boundaries. `\`` and `\'` match the text's start and end, `.` any character but a
  newline, and `*`, `+`, `?` are literal where an expression starts. `\(?:...\)` is a shy
  group and `\(?N:...\)` an ordinary (numbered in order) group. `\=` and the category
  classes `\cX`, `\CX` MUST be refused.
- **R16** A regexp of a string function (`string-match`, `string-match-p`,
  `replace-regexp-in-string`, `split-string`, `string-trim-left`, `string-trim-right`,
  `directory-files`' MATCH) and of a search in a Lisp buffer MUST be translated by
  elisp-lite's translator (`lisp/elisp-lite/regexp.rkt`, elisp-lite.md). A search in a core
  buffer MUST be translated and run by the core (`core/src/lisp_text.rs`), in the same
  dialect (R108).
- **R17** A regexp that is not one MUST be an error: in a string function or a Lisp buffer,
  `exn:fail:user` "WHO: Invalid regexp "RE""; in a core buffer, the query's error kind
  `bad-input`, raised as `exn:fail:edom`, with a message beginning "Invalid regexp". The core
  MUST refuse a regexp longer than 64 KiB (bytes) or one whose compiled form exceeds its size
  limits without building it.
- **R18** Every search, string or buffer, MUST fold case exactly when the setting
  `case-fold-search` is true (for a buffer with its own value, that value). When the setting
  cannot be read (no core, no reader), case MUST be folded.
- **R19** In an invoke, `case-fold-search` MUST be read at most once for each pair of invoke
  context and tree backend while the setting generation is unchanged, and read again after
  it changes. Outside an invoke it MUST be read at every search.
- **R20** The match data MUST be replaced by every successful `string-match`, `looking-at`,
  `looking-back`, `re-search-forward`, `re-search-backward`, `search-forward`,
  `search-backward`, and by each match `replace-regexp-in-string` replaces. `string-match-p`,
  `looking-at-p` and an unsuccessful match MUST leave it as it was.
- **R21** After a string match the match data's groups MUST be 0-based string indices; after
  a buffer match they MUST be 1-based positions. `(match-beginning N)` and `(match-end N)`
  MUST answer #f when there is no match data, N is beyond the groups, or group N did not
  match. `(match-data)` MUST answer `(S0 E0 S1 E1 ...)` with `'() '()` for a group that did
  not match, and `'()` when there is no match data.
- **R22** `(match-string N STRING)` MUST be the substring of STRING the group's indices
  delimit; `(match-string N)` MUST be `(buffer-substring (match-beginning N) (match-end N))`
  of the current buffer. Either answers #f when the group did not match.
- **R23** `(string-match RE STRING START)` MUST refuse a non-string RE or STRING with a
  contract error naming `stringp`. START counts from the end when negative; the answer is
  the index where the first match at or after START begins, or #f.
- **R24** `replace-regexp-in-string` MUST replace every non-overlapping match from START
  (default 0) on, and answer the result without the characters before START. REP is a string,
  in which `\&` is the whole match, `\N` (N a digit) group N (`""` for a group that did not
  match) and `\\` a backslash unless LITERAL is true; or a procedure, called with the whole
  match's text, whose answer is inserted as it is. With SUBEXP only group SUBEXP of each
  match is replaced. After an empty match the search MUST go on one character further.
- **R25** `replace-match` MUST raise `exn:fail:user` "replace-match: no match to replace"
  when there is no match data, and "replace-match: group N did not match" when group SUBEXP
  (default 0) did not match. NEW is expanded as R24's REP string. With STRING it MUST answer
  STRING with the group replaced; else it MUST delete the group's text from the current
  buffer, insert the replacement there, leave point after it, and answer #f. Unless
  FIXEDCASE is true: when the replaced text contains a letter and equals its upper case, the
  replacement MUST be upcased; else, when it equals its title case, the replacement MUST be
  title-cased; else it is used as it is.

### Searching the buffer

- **R26** `re-search-forward` MUST find the first match that starts at or after point and
  ends at or before BOUND (default `(point-max)`), and move point to its end;
  `re-search-backward` MUST find the match that starts latest at or after BOUND (default
  `(point-min)`) and ends at or before point, and move point to its start. Each answers the
  new point and sets the match data (R20). `search-forward` and `search-backward` are the
  same for `(regexp-quote STRING)`.
- **R27** BOUND MUST be a position (R2), taken as `(min BOUND (point-max))`. COUNT (default 1)
  repeats the search COUNT times, each from where the last left point; a negative COUNT
  searches the other way.
- **R28** A search that fails MUST, with NOERROR nil, raise `exn:fail:user` "Search failed:
  "WHAT"" (WHAT the regexp, or the string given to `search-forward`, written with `~s`);
  with NOERROR `#t`, answer #f and leave point; with any other NOERROR, move point to BOUND,
  or to `(point-max)` forward and `(point-min)` backward without one, and answer #f.
- **R29** `(looking-at RE)` MUST be true when a match of RE starts exactly at point;
  `(looking-back RE LIMIT)` when a match ends exactly at point and starts at or after LIMIT
  (default 1; a LIMIT below 1 is 1), and then the match data is that of the match that
  starts latest. GREEDY is accepted and ignored.
- **R30** One `search` query MUST NOT run on the core's thread for more than 100 ms (editor's
  monotonic clock); past that it gives up with error kind `search-too-long`. The core keeps
  the 32 most recently used compiled regexps.

### Lines

- **R31** `(forward-line N)` (N default 1, nil being 1) MUST move point to the start of the
  line N lines away (N <= 0: backward, 0 being the current line's start) and answer the
  shortage: forward, the lines it could not move, where moving onto the end of a last line
  without a newline counts as a line moved; backward, the negative count it could not move.
- **R32** `(line-beginning-position N)` MUST be the start of the line N - 1 lines away and
  `(line-end-position N)` the end of that line, before its newline, without moving point.
  `beginning-of-line` and `end-of-line` move point there and answer #f.
- **R33** `(line-number-at-pos P)` MUST be 1 plus the number of newlines before P (default
  point); ABSOLUTE is ignored. `(count-lines A B)` MUST be the number of newlines between them
  plus 1 when the range is not empty and its last character is not a newline;
  IGNORE-INVISIBLE is ignored.
- **R34** `bolp` MUST be true at the buffer's start or after a newline; `eolp` at the end or
  before a newline; `bobp` when point is 1; `eobp` when point is `(point-max)`.

### Text properties, faces and overlays

- **R35** `put-text-property` in a core buffer, with a tree backend, MUST queue one
  `set-prop` op over offsets `[min-1, max-1)` in the command's batch; with START = END, in a
  Lisp buffer, or without a tree backend it MUST send nothing. PROP is a symbol or a string
  (else a contract error). VALUE MUST be sent as: the core's face name for Emacs's
  `font-lock-keyword-face`, `-string-face`, `-comment-face`, `-type-face`,
  `-function-name-face`, `-constant-face` (`"keyword"`, `"string"`, `"comment"`, `"type"`,
  `"function"`, `"constant"`); a symbol's name for another symbol; `()` (unset) for #f and
  `'()`; else as a setting's value (R50). It answers #f. OBJECT is ignored.
- **R36** `remove-text-properties` MUST unset each property named at the even places of the
  list PROPS over the range, and answer #t. `add-face-text-property` MUST set `face` to FACE
  over the range, replacing the face there was; APPENDP and OBJECT are ignored.
- **R37** `get-text-property` MUST answer the core's value of the property at the position,
  as the wire gives it (a string for a face), or #f when unset.
- **R38** `defface` MUST take a list of clauses `(DISPLAY ATTRIBUTE VALUE ...)`: DISPLAY `t`
  or `default` applies to every theme, a list containing `(background dark)` to the dark
  themes, one containing `(background light)` to the light ones, any other list to every
  theme; any other DISPLAY is a contract error. The attributes MUST be `:foreground`,
  `:background` (a string: `"#rrggbb"` or a theme colour's name), `:inherit` (a face),
  `:weight` (`bold`, or `normal`/`regular`) and `:slant` (`italic`, or `normal`/`regular`);
  any other attribute is `exn:fail` "defface: FACE: edom does not draw ATTR (it draws
  :foreground, :background, :inherit, :weight and :slant)". For `:foreground` and
  `:background` a theme-specific value MUST win over an every-theme one; `:inherit`,
  `:weight` and `:slant` given under one display condition apply as well, as
  [faces-themes R63](../engine/faces-themes.md#R63) says. DOC MUST be a string. It sends one `define-face` and answers FACE.
- **R39** `make-overlay` MUST give the overlay the next number of the runtime's counter
  (from 1) and run `overlay-make ID START-1 END-1` in the current buffer. `overlay-put` MUST
  keep PROP and VALUE for `overlay-get`, and for `face` run `overlay-face` (VALUE as R35's,
  `()` for nil) and for `after-string` run `overlay-after-string` (a non-string is `()`).
  `move-overlay` MUST run `overlay-make` again and then send its `face` and `after-string`
  again. `delete-overlay` runs `overlay-delete` and answers #f. `overlay-start` and
  `overlay-end` MUST query `overlay` in the overlay's buffer and answer 1-based positions, or
  #f once it is deleted. BUFFER, FRONT-ADVANCE and REAR-ADVANCE are ignored: an overlay is
  always of the current buffer.

### Files and the environment

- **R40** `file-exists-p` MUST be true of an existing file or directory, `file-directory-p` of
  a directory, `file-regular-p` of an existing non-directory, and `file-readable-p` of an
  existing file or directory whose permissions include `read`. Each expands NAME with
  `expand-file-name` first.
- **R41** `(directory-files DIR FULL MATCH NOSORT)` MUST answer `"."`, `".."` and DIR's
  entries, those MATCH (an Emacs regexp, case not folded) matches when MATCH is given, sorted
  by `string<?` unless NOSORT, each prefixed by `(file-name-as-directory DIR)` when FULL.
- **R42** `insert-file-contents` MUST read the whole file as UTF-8 text, take the characters
  from BEG (default 0) to `(min END length)` (character offsets), insert them at point, leave
  point before them, and answer `(ABSOLUTE-FILE CHARACTERS-INSERTED)`. VISIT and REPLACE are
  ignored.
- **R43** The file functions of R40 to R42 MUST act as the principal that calls them, under
  its security guard (runtime.md): the owner reads what the owner may; a guarded package only
  below its own directory, the installation's and collections' files, and what the owner
  granted. A refusal MUST raise `exn:fail` "WHO: package NAME may not use PATH (the owner
  was asked)" and send `access-refused` for the directory; `file-exists-p` and its kin raise
  then rather than answer #f.
- **R44** `getenv` MUST refuse a non-string with a contract error naming `stringp` and answer
  the variable's value or #f. Guarded code MUST see only the environment its guard gives it
  (SEC-0092: locale, time, paths and the terminal's variables).
- **R45** The file-name functions MUST read no file. `expand-file-name` MUST make NAME
  absolute against DIR (default the process's current directory), `~` and `~/` being the
  home directory in either, resolve `.` and `..`, and end in `/` only when NAME did or the
  result is `/`. `file-name-directory` MUST answer the part up to and including the last
  `/`, or #f when there is none; `file-name-nondirectory` the part after it.
  `file-name-extension` MUST answer the text after the last `.` of the last part when that
  `.` is not its first character, else #f (`""` with PERIOD); with PERIOD the dot is
  included. `file-name-sans-extension` removes it. `file-name-as-directory` MUST answer
  `"./"` for `""` and add a `/` unless there is one; `directory-file-name` removes trailing
  slashes from a name longer than one character. `file-name-absolute-p` MUST be true of
  absolute paths and names starting with `~`. `abbreviate-file-name` MUST write the home
  directory, or a name under it, with `~`.

### Timers

- **R46** `run-with-timer` and `run-with-idle-timer` MUST refuse an F that is not a procedure,
  and a SECS or REPEAT that is not nil, a non-negative integer or a non-negative real, with a
  contract error. They MUST subscribe a handler that calls `(F ARG ...)` to
  `timer-event-handler` and run `timer-start HANDLER SECS REPEAT IDLE`, an integer sent as
  it is, another real as its decimal string, nil as `()`. `run-with-idle-timer` sends REPEAT
  as 0 when REPEAT is non-nil and `()` otherwise. When the core says the timer is due, F runs
  as a hook's run (runtime.md).
- **R47** `cancel-timer` MUST refuse a non-timer with a contract error naming `timerp`, run
  `timer-cancel HANDLER`, unsubscribe the handler, and answer #f.

### Numbers, hash tables, sequences, strings

- **R48** `/` of integers only MUST truncate toward zero; with any float it MUST answer a
  float. An integer division by zero MUST raise `exn:fail:contract:divide-by-zero` "/:
  Arithmetic error". With one argument it is the reciprocal (`(quotient 1 A)` for an
  integer). Characters MUST be taken as their code points by `/`, `1+`, `1-`, `float` and the
  rounders; any other non-number is a contract error naming `number-or-marker-p`.
- **R49** `%` MUST take integers only (a contract error naming `integer-or-marker-p`) and
  answer the remainder with the dividend's sign; `mod` the modulus with the divisor's sign,
  of floats too. `floor`, `ceiling`, `round` and `truncate` MUST answer exact integers, of
  `N / DIVISOR` when DIVISOR is given; `round` takes halves to the even integer.
  `(random LIMIT)` MUST answer an integer in `[0, LIMIT)` for a positive integer LIMIT, and
  otherwise an integer in `[0, 4294967087)` (R105).
- **R50** A value sent as a setting's value (setopt, add-to-list, put-text-property) MUST be:
  a string, boolean or exact integer as it is; the symbol `nil` as `()` and `t` as #t;
  another symbol as its name; another real as the decimal string of its float; a list
  element by element; a pair `(A . B)` as the list `(A B)`. Anything else is a contract
  error naming "a string, symbol, boolean, number or list".
- **R51** `make-hash-table` MUST make an `eql` table unless `:test` is given; `:test` MUST be
  `eq`, `eql` or `equal`, else a contract error; other keyword arguments are ignored.
  `gethash` answers DEFAULT (default #f) for a missing key; `puthash` answers VALUE; `remhash`
  and `maphash` answer `'()`; `clrhash` answers TABLE. Each refuses a non-table with a
  contract error naming `hash-table-p`.
- **R52** A sequence MUST be a list, a vector or a string; another value given to `length`,
  `reverse`, `elt`, `sort` or a `seq-` function is a contract error naming `sequencep`.
  `reverse`, `sort`, `seq-take` and `seq-drop` answer a sequence of the argument's kind; the
  other `seq-` functions answer lists. `sort` MUST be stable and MUST NOT change its
  argument. Every predicate's `'()` MUST be taken as false. `seq-reduce` calls `(F ACC X)`.
- **R53** `(nth N L)` MUST answer `'()` for N beyond the list and `(nthcdr N L)` `'()` for N
  beyond its length. `(number-sequence FROM TO SEP)` MUST answer FROM to TO inclusive by SEP
  (default 1), and `(FROM)` without TO. `aref` and `aset` take vectors and strings (else a
  contract error naming `arrayp`); `aset` answers the value.
- **R54** `(split-string S SEPARATORS OMIT-NULLS TRIM)` MUST split S at the matches of
  SEPARATORS (an Emacs regexp; default `[ \f\t\n\r\v]+`), remove TRIM's matches at each
  piece's ends when TRIM is given, and leave out empty pieces when SEPARATORS was not given or
  OMIT-NULLS is true.
- **R55** `string-to-number` MUST read a decimal integer or float after leading spaces, tabs
  and newlines, and answer 0 when there is none. `upcase`, `downcase` and `capitalize` take a
  character or a string. `string-trim-left` and `string-trim-right` remove a match of REGEXP
  (default `[ \t\n\r]+`) at the start or end; `string-blank-p` is true of strings of spaces,
  tabs, newlines and returns only; `concat` joins strings and sequences of characters.

### Commands and invocation

- **R56** `define-command` MUST register NAME, its effect class (`pure`, `local`,
  `reversible` or `external`, `reversible` by default; any other is a syntax error), its
  docstring (a string literal before at least one more body form, else `""`), and its source
  file and line, with `define-command`; and bind NAME to a command value that, called as a
  function, runs the body here in the caller's context.
- **R57** A command with parameters MUST run with the invoke's arguments when there are any;
  with none and an `#:interactive` SPEC, with what SPEC reads; and MUST raise a contract
  error "takes N argument(s)" (with ", and has no #:interactive to read them" when there is
  no SPEC) when the count differs from its arity. `#:interactive` on a command without
  parameters is a syntax error.
- **R58** An `#:interactive` string MUST be read one code a line after removing leading `*`,
  `@` and `^`: `s` read-string, `n` read-number, `N` the prefix argument if given else
  read-number, `b` a buffer's name (match required), `B` any buffer name, `f` an existing
  file's name, `F` any file's name, `D` an existing directory, `c` read-char, `r` two
  arguments `(region-beginning)` `(region-end)`, `d` point, `i` #f, `p`
  `(prefix-numeric-value)`, `P` `(prefix-arg)`; the rest of the line is the prompt. Any other
  code is a contract error naming the codes. A non-string SPEC is an expression whose value is
  the argument list.
- **R59** An error a command's body raises without an error kind MUST reach the core with kind
  `control-error` and its message.
- **R60** `run-command` MUST take a command value, a symbol or a string (else a contract error
  "a command: a command value, a symbol or a string"), send `run-command` after the queued
  edits, wait for it, and answer the command's value (protocol 26, decision 0184; nil for a
  command that returns none, and for one that left a prompt open). Errors of
  the command MUST be raised as `exn:fail:edom` with the core's kind (`effect-denied`,
  `not-current`, ...). `#:buffer` defaults to `(command-buffer)`. Without a core it raises
  "run-command: no connection to the core".
- **R61** `(prefix-arg)` MUST answer the invoke's prefix argument (`C-u` alone 4, `-` alone
  -1) or #f; outside an invoke #f. `(invoke-args)` MUST answer the invoke's arguments,
  `'()` outside one.

### Keys

- **R62** A keymap MUST be written as a symbol: `global-map` is the layer `"global"`,
  `evil-normal-state-map` `"evil-normal"`, `evil-visual-state-map` `"evil-visual"`,
  `evil-insert-state-map` `"evil-insert"`, `evil-motion-state-map` `"evil-motion"`,
  `evil-operator-state-map` `"evil-operator-pending"`; any other symbol ending in `-map` is
  the layer of that name. A list of them means each. Anything else is a contract error.
- **R63** In the key forms, a command written as a bare identifier MUST be the command of
  that name, whatever the identifier is bound to; any other expression is evaluated and MUST
  give a command value, a symbol, a string, or #f to unbind. KEY MUST be a string, else a
  contract error. Each binding sends `bind-key LAYER KEY COMMAND [LABEL]`, or `unbind-key
  LAYER KEY` for #f. `define-keys` and `evil-define-key` with an odd number of key forms are
  a syntax error.
- **R64** `leader` MUST bind `"SPC " KEY` in `"evil-leader"`, and `leader-group` label it
  there; `localleader` MUST bind KEY in `"LAYER/localleader"`. `keymap-label` and
  `leader-group` send `label-key`, #f removing the label.
- **R65** `evil-define-key` STATE MUST be `normal`, `visual`, `insert`, `operator`, `emacs`
  or `motion` (`normal`, `visual` and `operator`), or a list of them, else a contract error.
  For a keymap other than `'global` the layer is `"LAYER/STATE"`; for `'global` it is
  `"evil-STATE"`, `"evil-operator-pending"` for `operator` and `"global"` for `emacs`.

### Settings and variables

- **R66** `setopt` MUST take names and values in pairs (an odd count is a syntax error); a
  name is an identifier or a quoted one (else a syntax error). Each pair MUST run
  `package-set "" NAME VALUE PLACE`, VALUE converted by R50 and PLACE `"FILE:LINE"` of the
  form or `""`.
- **R67** `setq-local` MUST run `setq-local NAME VALUE`, with the current buffer's id as a
  third argument when there is a tree backend.
- **R68** `define-setting` MUST send `define-setting` with the name, the type, the default
  (R50), the docstring, whether it is local, and the file and line. The type is T as written
  (`bool`, `int`, `number`, `string`, `path`, `size`, `value`, `(choice A ...)`, `(list-of
  T)`, `(or T ...)`, `(cons A B)`; anything else, `program` included, is `exn:fail:user`
  naming these), or without `#:type` the
  default's: `bool`, `int`, `string`, else `value`. In a file that declared a package P, a
  name not already starting `P-` MUST be registered as `P-NAME`. NAME is then bound to the
  setting's value read from the core at each use; `set!` of it is a syntax error.
- **R69** `(symbol-value 'NAME)` MUST answer the setting's value (in a command, the command
  buffer's own if it has one), the strings of a `choice` type read back as symbols; when the
  core says no such setting (`bad-input`), the value of the top-level variable NAME; else
  `exn:fail:user` "symbol-value: NAME is not a setting or a variable". A non-symbol is a
  contract error.
- **R70** `add-to-list` MUST read the setting, refuse a value that is not a list with
  `exn:fail:user` "add-to-list: NAME is not a list: V", and, unless ELEMENT (converted by R50)
  is a member, set it as R66 does with ELEMENT first, or last with APPEND.

### The echo area and progress

- **R71** `(message FMT ARG ...)` MUST send `message` with the formatted text and answer it;
  `(message nil)` (#f or `'()`) MUST send `""` and answer #f; a non-string FMT is a contract
  error. Without a core the text goes to standard error as "edom: TEXT".
- **R72** `make-progress-reporter` MUST refuse a non-string MSG, number the reporter from the
  runtime's counter, and run `progress-reporter-update ID TEXT MIN MAX VALUE` (MIN and MAX as
  given when exact integers, else `()`; VALUE CURRENT, or MIN). `progress-reporter-update`
  sends the same with VALUE (an exact integer, else `()`) and TEXT MSG followed by SUFFIX when
  it is a string; `progress-reporter-done` runs `progress-reporter-done ID`. A non-reporter is
  a contract error.

### Prompts and the region

- **R73** A prompt MUST raise `exn:fail:edom` kind `not-running` "nothing here can wait for
  the owner's answer to a prompt" when no minibuffer reader is installed. Leaving it (C-g)
  MUST raise `exn:fail:edom` kind `quit`. A prompt that is not a string, and an INITIAL,
  HISTORY (a symbol or a string) or DEFAULT of the wrong type, is a contract error. After the
  answer the setting generation MUST increase.
- **R74** `read-string`, `completing-read`, `read-number` and `read-passwd` MUST answer
  DEFAULT for an empty answer when DEFAULT is given.
- **R75** `completing-read`'s COLLECTION MUST be a list of strings, symbols (sent as their
  names), `(TEXT ANNOTATION)` lists of two strings, or an alist's entries (a pair whose car,
  a string or a symbol, is the candidate), or a hash table, whose keys are the candidates,
  sorted; another collection or item is a contract error (a function as COLLECTION
  included). PREDICATE, when given, keeps the items it is true of (called with the entry,
  or with a hash table's key and value, as Emacs's). REQUIRE-MATCH true
  requires a candidate; `#:category` is sent as its printed name.
- **R76** `y-or-n-p` MUST ask PROMPT followed by `"(y or n) "` with the candidates `y` and `n`
  (kind `y-or-n`) and `yes-or-no-p` PROMPT followed by `"(yes or no) "` with `yes` and `no`,
  a match required; each answers whether the answer was the first.
- **R77** `read-number` MUST ask again, saying "Please enter a number.", until the trimmed
  answer is a number as Emacs's reader takes one: an exact integer (`#x10` included) or a
  finite float, read by `string->number` in radix 10 (`1/2` and `+inf.0` are refused). With DEFAULT the prompt's
  trailing `": "` is replaced by `" (default DEFAULT): "`.
- **R78** `read-passwd` MUST ask with kind `secret`; with CONFIRM it asks "Confirm password: "
  and starts over, saying "The two passwords differ; type it again", until both
  agree.
- **R79** `read-file-name` and `read-directory-name` MUST ask with kind `file` or `directory`,
  DIR and DEFAULT, MUSTMATCH as "a match required", and history `file-name-history` unless
  `#:history` is given.
- **R80** `read-char` MUST ask with kind `char` and answer the first character of the answer,
  or `#\return` for an empty answer.
- **R81** `read-buffer` MUST be `completing-read` over the buffers' names, history
  `buffer-name-history`, category `buffer`, a DEFAULT buffer id taken as its name.
- **R82** `region-beginning` and `region-end` MUST answer the 1-based start and end of the
  region the `region` query gives, and raise a contract error "The mark is not set now, so
  there is no region" when it gives none. `region-active-p` is whether there is one,
  `use-region-p` whether there is one that is not empty.

### Hooks and transactions

- **R83** `add-hook` MUST take as F a procedure, a command value (kept as its name), a symbol
  or a string; anything else is a contract error. DEPTH MUST be nil, else a contract error
  "DEPTH is not supported: give #f". LOCAL true (or `#:local? #t`) adds F to the current
  buffer's own hook and needs a tree backend, else `exn:fail` saying "a local hook is the
  current buffer's". The hook `after-change` is `after-change-functions`. The same F on the
  same hook and buffer MUST be added once. Each addition sends `subscribe`.
- **R84** `remove-hook` MUST take F away and send `unsubscribe` with its id, answering #t, or
  answer #f when it was not there. `hook-functions` MUST answer the hook's global functions,
  or with `#:local? #t` the current buffer's, first added first, command names as symbols.
- **R85** A command named as a hook's function MUST run, at each run of the hook, as
  `run-command` with no arguments; a name ending in `-mode` with prefix argument 1.
- **R86** The transaction accessors MUST refuse a value that is not a transaction (a §6 `hook`
  record) with a contract error naming `transaction?`.

### Modes

- **R87** `define-minor-mode` MUST refuse a NAME not ending in `-mode` and any `#:variable`
  with a syntax error, and send `define-mode` with the name, docstring, whether global, the
  lighter, the layer (KEYMAP's when it names one, else `NAME-map`), file, line, whether it
  has a BODY and whether `#:init-value` is true. A `#:keymap` list of `("KEY" . COMMAND)`
  pairs MUST be bound in `NAME-map`; another item is a contract error. `#:after-hook FORM`
  MUST be added to `NAME-on-hook` and `NAME-off-hook` as a function that runs after the
  hook's others.
- **R88** A mode name, read, MUST be whether the mode is on in the current buffer (its
  setting); called with ARG, it MUST turn the mode off for zero or a negative real, toggle it
  for `'toggle`, and turn it on otherwise (no argument and nil included). In an invoke it
  runs the mode's command with 1 or 0; outside one it MUST set the mode's setting as `setopt`
  does, with the form's place. More than one argument is a contract error. This holds for a
  mode the file defines and for any unbound identifier ending in `-mode`.
- **R89** `define-derived-mode` MUST refuse a NAME not ending in `-mode` with a syntax error
  and send `define-derived-mode` with the name, the parent (a symbol's or string's name, #f
  or `'()` for none, else a contract error), the docstring, the mode-line name (the string
  before the docstring, else `#:lighter`, else `""`), the layer (`#:keymap`'s, else
  `NAME-map`), file, line and whether it has a BODY.
- **R90** `major-mode` MUST be the first of the `major-mode` query's modes as a symbol, or #f
  for none; `derived-mode-p` MUST answer the first argument the chain contains, or #f.

### Advice

- **R91** `advice-add` MUST refuse a HOW other than Emacs's ten combinators (`:around`,
  `:before`, `:after`, `:override`, `:before-while`, `:before-until`, `:after-while`,
  `:after-until`, `:filter-args`, `:filter-return`, written with or without the colon), a
  PROPS that is not an association list, a `depth` not an integer from -100 to 100 and a
  `name` not a symbol or string, with a contract error. The same function on the same NAME
  MUST be added once; advice with the `name` of earlier advice on NAME replaces it.
- **R92** Advice on a function defined at a file's top level with `define` (without keyword
  formals) MUST run here at every call of it; advice on anything else is advice on the
  command of that name and MUST be sent with `advise`. Advice MUST run with the lowest depth
  outermost and, of one depth, the newest outermost, each piece as the package that added
  it, with Emacs's meaning of each combinator (`lisp/runtime/api.rkt`); `:filter-args`
  advice that answers a non-list is a contract error.
- **R93** `advice-remove` MUST take FUNCTION (or the `name` PROPS gave it) off NAME, sending
  `unadvise`, and answer whether it was there. `advice-member-p` MUST answer whether it is
  there. `advice-mapc` MUST call `(F FUNCTION ((depth . D)))` for each piece, outermost
  first. Advice the core says is inactive (its package is disabled) MUST NOT run.

### Packages and processes

- **R94** `define-package` MUST refuse a non-string version or description with a contract
  error, raise `exn:fail:user` "define-package: FILE: define-package belongs in the file
  loaded as the package (LOADED), not in a file it requires" when it is in another file than
  the one being loaded as a package (a store package's files excepted), and "define-package:
  NAME: not in a file loaded as a package" outside one; else send `define-package` with the
  name, kind `lisp`, version (default `"0"`), description, the dependencies' names and the
  source. A dependency is NAME or `(NAME ["VERSION"] [#:source S] [#:pin P])` (else a syntax
  error).
- **R95** `package-enable` and `package-disable` MUST take a symbol or a string (else a
  contract error) and run the native command of their name with it. `packages` MUST answer
  the `packages` query's list.
- **R96** `elisp-package` MUST refuse a confined principal (R100), resolve a relative PATH
  against the directory of the file the form is in and `~/` against the home directory, load
  it with elisp-lite's loader, and, when commands were refused, show "PATH: CMD, ... not
  loaded, missing FN, ...".
- **R97** `start-process` MUST send `process-start` and answer the process's id. Output MUST
  reach `#:on-output` as `(STREAM TEXT)`, STREAM `'stdout` or `'stderr`, and the end
  `#:on-exit` with the status or #f. With `#:lines?` each call MUST get one whole line without
  its newline, the last unterminated line of each stream coming at exit before `#:on-exit`.
  The core MUST refuse a command whose effect class is not `external` (`effect-denied`).
  `process-send-string`, `process-send-eof` and `kill-process` send `process-send`,
  `process-close` and `process-kill`.

### Principals

- **R98** Every function here MUST act as the principal running it (`current-package`); a
  guarded package's file access is bounded by R43 and its environment by R44.
- **R99** The overlay counter, the progress-reporter counter and the hooks' registry are one
  per runtime. The match data MUST be one per principal (R107).
- **R100** A confined principal MUST be refused, with `exn:fail` "NAME may not WHAT: it may
  query, edit and run commands, not leave code behind (decision 0070)", by `define-command`,
  every key form, `add-hook`, `remove-hook`, `advice-add`, `advice-remove`, `elisp-package`
  and every timer (which adds a hook).
- **R101** A buffer search with BOUND MUST raise `exn:fail:user` "The search bound is on the
  wrong side of point" before searching when BOUND (taken as in R27) is before point for a search
  that goes forward, or after point for one that goes backward (the direction after a
  negative COUNT), as Emacs's do; BOUND at point is a search that finds nothing.
- **R102** `string-to-number` with BASE 10 (or nil) MUST read integers and floats, a
  trailing `.` after digits making an integer (`"1."` is 1); with another BASE it MUST read
  only an optional sign and the longest run of that base's digits (`0`-`9`, then letters
  either case from 10), an integer, and answer 0 when there is none: `(string-to-number "ff"
  16)` is 255. Leading blanks are skipped; a BASE outside 2 to 16 MUST signal
  `args-out-of-range`.
- **R103** `nth` and `nthcdr` MUST take a negative N as 0; `elt` of a list past its end MUST
  answer nil (of a vector or a string it raises). `seq-contains-p` and `seq-position` MUST
  call TESTFN as `(TESTFN E ELT)`, E the sequence's element, as seq.el does.
- **R104** `(number-sequence FROM [TO INC])` MUST be `(FROM)` when TO is nil or equal to
  FROM; otherwise INC (default 1) of 0 MUST signal `args-out-of-range` (it would never end),
  and the answer is FROM + N*INC for N = 0, 1, ... while it is at most TO (INC
  positive) or at least TO (INC negative), as Emacs's.
- **R105** `(random LIMIT)` above 4294967087 MUST be uniform over `[0, LIMIT)`: it draws
  digits base 4294967087 and draws again when they fall in the top part of their range that
  is not a whole multiple of LIMIT. `(random t)` MUST seed the generator anew from the clock
  first, as Emacs's does.

- **R106** `replace-regexp-in-string` MUST apply `replace-match`'s case rule (R25) to each
  replacement, a string REP's or a function REP's answer, unless FIXEDCASE is true.
- **R107** Each principal (the owner, and each package by `current-package`) MUST have its
  own match data: a string or buffer match made by one MUST NOT change or be seen in
  another's `match-beginning`, `match-end`, `match-string`, `match-data` or
  `replace-match` (D-20).
- **R108** A regexp MUST mean the same in a search of a core buffer as in a string or a Lisp
  buffer (R16): the core's translator speaks elisp-lite's dialect with the standard syntax
  table (`\w` letters, marks and digits, so `_` is not a word character; the syntax classes
  `\s-`, `\s_`, `\s.`, `\s(`, `\s)`, `\s"`, `\s'`, `\s\`, `\s<`, `\s>` and the named classes
  as elisp-lite's; `\{,N\}`). A backreference MUST be refused there with "Backreferences are
  not supported in a search of edom's buffers"; `\b`, `\B`, `\<`, `\>`, `\_<` and `\_>` are
  there the `regex` crate's Unicode word boundaries (elisp-lite.md R101, C-24).

### Bounds, principals and errors (2026-11-21)

- **R109** Timers (SEC-0094, `core/src/timers.rs`): at most 1,000 timers MUST exist at once,
  counted over every principal; a `timer-start` of a new handler past that MUST fail with
  `bad-input` "timer-start: there are 1000 timers already", and starting a handler again
  restarts it without counting twice. A repeat, and an idle timer's wait, below 10 ms MUST be
  taken as 10 ms; a REPEAT of 0 for a plain timer is none. A principal other than the owner
  MUST start or cancel only a handler whose function is its own (`effect-denied` "P may not
  start handler H as a timer: it is not its own function"); a timer whose handler is another
  principal's when it falls due, or whose handler is gone (`remove-hook`, `reload-init`,
  runtime.md R80), MUST be dropped then, its function not called. A principal other than
  the owner MUST hold at most 100 of the 1,000 (`effect-denied` "P has 100 timers",
  `MAX_TIMERS_PER_PRINCIPAL`). SECS and REPEAT are bounded as R118 says.
- **R110** A string regexp (R16's string functions and Lisp buffers) MUST be at most 65,536
  bytes in UTF-8, as the core's (R17), else `invalid-regexp` "WHO: Invalid regexp: longer than
  65536 bytes"; a string match MUST stop at a break (a cancelled command, runtime.md R35),
  since it runs in the runtime with no time bound of its own. Compiled string regexps are kept
  in two caches (case folded or not) of at most 4,000 each, each cleared whole when full
  (`lisp/elisp-lite/regexp.rkt:273-291`); the caches' size is bounded as R126 says.
  (Divergence D16.)
- **R111** The match data MUST be one per principal as R107 says, with the owner one
  principal: the code of every init file, of a file one requires, and of edom's own Lisp MUST
  share one match data; each guarded package has its own and remote control its own. A
  principal's match data MUST hold the string of its last string match until its next
  successful match, and nothing of it MUST be reachable from another principal.
- **R112** `insert-file-contents` MUST read the file whole, under the caller's guard (R43),
  decoding invalid UTF-8 as U+FFFD; a text that cannot be sent in one frame once queued
  (runtime.md R68, R70) MUST fail the command with nothing of it inserted. No size bound is
  set on the read itself.
- **R113** A text query (`buffer-substring`, `char-after`, `char-before`, the searches,
  `looking-at`, `looking-back`, `get-text-property`, the tree's `text`) of a concealed buffer
  (a `read-passwd` prompt being typed) MUST be refused for every principal, the owner's code
  included; `point` and `point-max` MUST still be answered (SEC-0093). A prompt MUST be
  accepted only by the principal that opened it (SEC-0091).
- **R114** `defface` from a guarded package MUST be refused for a face the owner or another
  package defined, for a `#rrggbb` foreground or background that does not stand out by a
  contrast ratio of 3:1 from both white and black (or the pair from each other), and past 512
  faces a package, a name over 128 characters or a docstring over 4,096 (SEC-0106,
  `register-face!`).
- **R115** `run-command`, the key forms' commands and a hook's command (R85) run by a guarded
  principal MUST be checked by the core for that principal at every depth (SEC-0091): a
  native command that evaluates code, a file command without a `file` grant, or one off the
  editing allow-list is refused with `effect-denied`, whatever effect class the calling
  command declared.
- **R116** `define-setting` from a guarded package MUST NOT create a setting that names a
  program (R68 refuses `program`); `setopt` and `add-to-list` of a setting that names a
  program, or of any `remote-control-` setting, MUST be refused with `not-granted` unless the
  owner's code runs (packages.md R14).
- **R117** The library's error symbols MUST be control-language.md R74's: `search-failed` (R28),
  `invalid-regexp` (R17, R110), `args-out-of-range` (R2's out-of-range positions,
  R102, R104), `wrong-type-argument` (every contract error not named otherwise), `quit`
  (R73), `buffer-read-only` (kind `read-only` from the core).

### Principals sharing one runtime (2026-11-21, second pass)

Every guarded package, remote control's `eval` and the owner's code run in one Racket
process, so whatever the library keeps per runtime (commands, variables, hooks, advice) is
reachable by name from every principal unless a rule here says otherwise. The Racket guard
that holds files and programs is [runtime.md](runtime.md)'s and
[security/broker.md](../security/broker.md)'s; these rules are about the library's own
registries, which the guard does not see.

- **R118** A number of seconds given to `run-with-timer` or `run-with-idle-timer` (SECS or
  REPEAT) MUST be refused by the library with a contract error when it is above
  31,536,000,000 (a thousand years) or is not finite; the core MUST refuse (`bad-input`
  "timer-start: N is no number of seconds") any SECONDS or REPEAT whose due time it cannot
  represent, and MUST compute every due time (the first, a repeat's next, an idle timer's)
  with checked arithmetic, so that no value the runtime sends can panic the editor's thread
  or lose another principal's timers. (Divergence D17.)
- **R119** `define-command` run by a guarded principal MUST be refused (`effect-denied`
  "P may not define NAME: it is a command of Q") when NAME is a Lisp command another
  principal defined (the owner's, or another package's), so that no package takes over the
  keys, hooks and `run-command` calls that name it; a use-package stub its own package
  replaces is that package's. The owner's code MAY replace any Lisp command. Native commands
  are refused to everyone ([input/commands.md R4](../input/commands.md)). (Divergence D18.)
- **R120** `symbol-value` run by a principal other than the owner MUST answer, besides
  settings (R69), only a top-level variable that principal defined; another principal's
  variable MUST be as if it did not exist ("symbol-value: NAME is not a setting or a
  variable"), since an init file's `define` may hold a secret (an API token). A guarded
  principal's top-level `define` MUST NOT replace the record (R25 of
  [control-language.md](control-language.md)) of a variable or function another principal
  defined, so `describe-variable` and the owner's `symbol-value` keep seeing the owner's.
  (Divergence D19.)
- **R121** For a principal other than the owner, `hook-functions` MUST answer only the
  functions that principal added (another principal's are its closures and are not given
  out), `remove-hook` and `advice-remove` MUST remove only a function or named advice that
  principal added (answering #f for another's, which stays), and `advice-mapc` MUST call F
  only with that principal's own pieces. The owner's code sees and removes all of them.
  Removing a timer's function counts: no package can stop the owner's timers by taking their
  function off `timer-event-handler` (R109). (Divergence D20.)
- **R122** `elisp-package` MUST be refused (`exn:fail` "NAME may not load Elisp packages:
  only the owner's configuration does") for every principal but the owner, so that no
  package makes a new guarded principal whose own directory it chose, or runs Elisp from a
  directory the owner has not trusted ([security/grants-trust.md](../security/grants-trust.md)).
  A package that needs an Elisp library declares it for `use-package`
  ([packages.md](../packages-system/packages.md)). (Divergence D21.)
- **R123** `create-buffer` with `#:show? #t` run by a principal other than the owner MUST be
  refused (`effect-denied`), as the native `switch-to-buffer` is (R115, R124): showing a
  buffer is choosing what the owner's window shows. At most 1,000 buffers made by one such
  principal MUST exist at once; one more is `bad-input` "P has 1000 buffers". (Divergence
  D22.)
- **R124** For a guarded or confined principal, the library functions that run native
  commands off the editing allow-list (R115) MUST fail with the core's `effect-denied`
  rather than act: `make-overlay`, `move-overlay`, `overlay-put` of `face` or
  `after-string`, `delete-overlay` (`overlay-make`, `overlay-face`, `overlay-after-string`,
  `overlay-delete`), `make-progress-reporter`, `progress-reporter-update`,
  `progress-reporter-done`, `switch-to-buffer`, `kill-buffer`, `package-enable`,
  `package-disable` and `use-package`; `setopt` and `add-to-list` act only on its own
  package's settings (R116). `timer-start`, `timer-cancel` and `setq-local` are on the list.
  A rule giving a function's effect for the owner (R39, R72, R12, R95) is about the owner.
- **R125** A prompt (R73 to R81) opened by a principal other than the owner MUST show that
  principal's name before PROMPT (`[NAME] PROMPT`), a `read-passwd` prompt above all, so no
  package can ask for the owner's password as if edom or the owner's code asked; its HISTORY
  MUST be kept apart from the owner's (a package naming `file-name-history` or
  `minibuffer-history` gets a history of its own of that name), so the allow-listed
  `previous-history-element` (R115) cannot read the owner's inputs back into an answer the
  package accepts; and a `read-file-name` or `read-directory-name` prompt's completion MUST
  list only directories that principal's guard lets it read. (Divergence D23. The prompt's
  other bounds are [input/minibuffer.md](../input/minibuffer.md) R78, R79.)
- **R126** A string regexp's length (R110) MUST be counted as the core counts it, in bytes of
  UTF-8, and MUST be checked for every regexp a string function compiles, `split-string`'s
  SEPARATORS and TRIM included, each refusal being R17's `invalid-regexp` "WHO: Invalid
  regexp ...". The compiled-regexp caches MUST be bounded by the total length of the regexps
  they keep (at most 16 MiB of source across both), not only by their count, since every
  principal fills the same caches. (Divergence D16.)

### Hardening, third pass (2026-11-22)

Advice on functions, names shared across files, and timers against the clock and against
each other.

- **R127** A guarded or confined principal MUST advise only functions defined in its own
  files: `advice-add` on a function (R92's first case) that another principal's file
  defined MUST be refused in the runtime, before the piece is kept, with `not-allowed`
  `P may advise only its own functions`, as R76 of
  [input/settings-hooks-modes.md](../input/settings-hooks-modes.md) holds for commands.
  Function advice runs in the runtime and the core never runs it, so the core's check of
  commands does not cover it. Otherwise a package's `:around`, `:filter-args` or
  `:filter-return` piece on an owner's function receives every argument the owner's code
  passes and every value it returns (a token an init file's function fetches, a path it
  computes), and its `:override` or `:filter-return` decides what the owner's code then
  uses as the owner (a directory the owner's next command writes to). The owner's code MAY
  advise any function. (Divergence D24.)
- **R128** Function advice MUST be kept by the function it was added to, not by its bare
  name: two files that each `define` a function `helper` have two functions, and advice
  on one MUST NOT run on the other. `advice-add` of a name more than one file defines
  MUST say which it took, or be refused as ambiguous for a guarded caller. (Divergence
  D24.)
- **R129** A plain timer's due time (`run-with-timer`) MUST count time the Mac spent
  asleep, as Emacs's timers do (they are kept in wall-clock time): a timer due during
  sleep runs once at wake, and a repeating one runs once then and keeps its period from
  then (no catch-up runs). The clock MUST be one that never goes back (a change of the
  wall clock, a time-zone or daylight-saving change, NTP stepping MUST NOT move a due
  time). An idle timer MUST count waking as input, so that waking from sleep does not run
  every idle timer at once. (Divergence D25.)
- **R130** The owner's timers MUST NOT be refused because other principals hold timers:
  timers started by principals other than the owner MUST together hold at most half of
  `MAX_TIMERS` (500), each at most `MAX_TIMERS_PER_PRINCIPAL` (100), so that the owner
  can always start 500. Likewise for any other per-runtime cap a guarded principal fills
  (advice pieces per function, R65 of settings-hooks-modes.md: the owner's piece MUST NOT
  be refused because packages hold `ADVICE_MAX`). (Divergence D26.)

### Fourth pass: the control Lisp in the sandbox (2026-11-22)

- **R131** In the sandboxed runtime ([broker](../security/broker.md#R62)), the control Lisp's
  file functions (`insert-file-contents`, `directory-files`, `file-exists-p` and any other
  that reads or writes a file) MUST reach a directory the owner granted the calling package
  as elisp-lite's do (broker R66: through the core on the OS's refusal), or fail saying
  that the sandbox does not make it; a guarded control-Lisp package granted `~/notes` MUST
  NOT be refused a read there that the same package written in elisp-lite is given. (D27.)

### Builds, location lists and a document's files (2026-11-30, decision 0191)

- **R132** `compilation-start` MUST run PROGRAM with ARGS as a job of the core's
  (spec/packages/model.md R45 to R48), for the principal whose code calls it: a guarded
  package's run is its own process start, held to its process grants at the choke point;
  the owner's code holds every program. What it prints is kept, its last CAP characters (at
  most 4 Mi, the default), and shown in the buffer NAME (`*compilation*` by default) made
  now when SHOW? (the default), else by `compilation-show`; DIRECTORY is where it runs,
  CODE-FROM the directory whose code it runs (refused there unless the owner trusts it),
  TIMEOUT the seconds after which it is stopped (at most a day), PROGRESS what the mode line
  says while it runs, STREAMS `merged` (the default) or `output-then-error`. A run of NAME
  before is stopped. A guarded package MUST be refused a NAME whose run another principal
  started (or the core or a native package did), and an eighth run while seven of its own
  run. It answers #t at once: nothing waits for the program.
- **R133** ON-EXIT MUST be called once, when the run has ended, in a run of its own as a
  hook's function is (decision 0121: an invoke as its package, with the current buffer
  current), with `(:code N :timed-out B :cancelled B :failed MESSAGE :not-found B)`: CODE
  nil for a signal, FAILED nil unless the program could not start, NOT-FOUND whether that
  was because it was not found. Only the run's own function hears its end: the core sends
  `compilation-handle-exit` to that one handler, which a guarded package may name only when
  it is its own function (as a timer's, SEC-0094); the function is then taken off.
- **R134** `compilation-kill`, `compilation-show` and `compilation-output` MUST act on a run
  of NAME only when it is the caller's (R132's rule); `compilation-kill` answers whether one ran, its program
  killed (its end heard as R133 says, `:cancelled` #t); `compilation-show` answers the
  buffer, made if it is not there, with what the last run printed; `compilation-output`
  answers that text (`""` for none) and makes no buffer.
- **R135** `next-error-set-locations` MUST make LOCATIONS the location list of the code's
  package (a guarded package's own, whatever it names; the owner's code's by its file) and
  the list the core's `next-error`, `previous-error` and `first-error` go through next,
  visiting starting again from its first: each `(FILE LINE SEVERITY MESSAGE)`, FILE an
  absolute name or nil, LINE from 1 or nil (0 or less is nil), SEVERITY `error`, `warning`
  or `info`, MESSAGE what visiting it says (control characters dropped, at most 2000
  characters). More than 10,000 locations, or one of another shape, is refused whole. A
  list with errors visits only its errors (spec/packages/model.md R43).
- **R136** `next-error-next-location` MUST visit the location after the one visited last
  (the first at first; the one before, and the last at first, with BACKWARD), as the core
  visits one (model R44: the file opened when it is a file here, point at its line, its
  message said), and answer its index; nil past the last. `next-error-goto-location`
  visits location N and makes it the one visited last. `next-error-locations-p` answers
  whether the package's list is set (an empty one too); `next-error-clear-locations` takes
  it away.
- **R137** `next-error-list-buffer` MUST write the buffer NAME (made in the current
  workspace if it is not there), read-only, in MODE, with one line each `(TEXT INDEX)`
  (newlines taken out; at most 10,000), and answer it; `RET` on a line then visits location
  INDEX of the package's list and makes it the one visited last (`compile-goto-error`),
  "No error on this line" for a line without one. MODE MUST be `compilation-mode` or a mode
  derived from it; a buffer of NAME that this did not make for the same package's list is
  refused, never written.
- **R138** The core's `compilation-mode` (from `special-mode`, "Compilation" on the mode
  line) MUST bind `RET` to `compile-goto-error` in its keymap and its normal-state part, so
  that every mode derived from it has it below its own keys; a guarded package, which may
  not bind `RET` (spec/input/keymaps.md R91), gets it this way.
- **R139** `file-local-variables-alist` MUST answer what the buffer's text says of itself
  as the core reads it (spec/packages/model.md R58: the first line's `-*- -*-` and the last
  `Local Variables:` block within the last 3000 characters), in order, as data and never
  evaluated: a symbol, `t` as #t and `nil` as nil, a string, an integer, a character, a
  list, a dotted list and a vector as themselves.
- **R140** A guarded package's runs MUST be stopped and its location list taken away when
  it is disabled; `reload-init` stops every run the Lisp started.
- **R141** `buffer-file-name` MUST answer the file the buffer visits on this machine or #f;
  `buffer-modified-p` whether it has changes not saved; `get-file-buffer` the buffer that
  visits FILE (a PDF buffer whose file it is among them) or #f; `find-file-noselect` that
  buffer, visiting FILE when there is none, shown nowhere, held to the files the owner
  granted a guarded package as `find-file` is; `file-truename` FILE with its links followed
  as trust follows them (`~/` the owner's home, as the core has it); `project-current` the
  root of DIRECTORY's project as a directory name (the current buffer's file's directory
  without DIRECTORY), or #f; `project-root` the root.
- **R142** `trusted-or-ask` MUST answer whether code from DIRECTORY may run and, when it
  may not, ask the owner once whether to trust it, telling REASON (a guarded package's
  prefixed `PACKAGE: `), never waiting for the answer. With WHAT, a refusal MUST be the
  core's error "DIR is not trusted, so WHAT does not run there (M-x trust-directory)",
  signalled in the same step as the question, so that nothing (a prompt) comes between.
- **R143** `display-buffer` MUST show BUFFER in the window of the current workspace that
  shows it, else in another window, the selected window staying selected; `pop-to-buffer`
  the same and select it (spec/packages/model.md R37). With `#:beside OTHER`, a buffer,
  `display-buffer` MUST use OTHER's workspace, whichever is on screen: BUFFER moves there,
  the windows that showed it elsewhere closing, and is shown in the window there that shows
  it, else at the right of OTHER's, fitted to its text: at most 80 columns or half the area,
  and at least 80 columns or half of what the two windows have, so that one that says little
  yet does not open narrow. A window resized by hand keeps its size (spec/packages/model.md
  R38); where no window shows OTHER it is shown in none. `pdf-sync-forward` runs a PDF
  buffer's forward search for LINE of FILE (spec/web/pdf.md R126).
- **R144** `string-search` MUST answer where NEEDLE first is in HAYSTACK at or after START
  (0), case never folded and the match data untouched, or nil; START past the end is "args
  out of range". `plist-get` answers the value after PROP (by `eq?`) in a property list, or
  nil.
- **R145** `define-function`'s parameters MUST take Emacs's `&optional` (each later
  parameter nil when not given) and `&rest` (one name, the last: the rest as a list).
- **R146** A guarded package MAY run the native commands of R132 to R143, R147, R148 and
  `compile-goto-error` (beyond the commands that only edit, spec/security/principals.md
  R18): each holds it to its own runs, list and buffers as these rules say, and
  `find-file-noselect` to the files granted it.
- **R147** `executable-find` MUST answer the absolute file name of the first executable
  regular file named COMMAND on exec-path as spec/platform/processes.md R87 has it, for the
  current buffer's default directory (its project's environment), or #f; COMMAND with a
  `/` finds nothing, REMOTE is ignored, and nothing is run or asked: running what it found
  is still held to the package's process power.
- **R148** `minibuffer-contents` MUST answer the input of the open prompt, and
  `minibuffer-set-candidates` MUST make its argument (at most 1,000 candidates, each TEXT or
  `(TEXT ANNOTATION)`) the prompt's candidates, shown in their order whether or not they
  match the input, a selection moved down staying on its candidate; both only when the
  principal that asks opened the prompt (the owner's code: a prompt of the owner's). For
  another principal's prompt, a question only the owner answers, a secret, and a prompt
  whose candidates the core finds, both MUST answer nil and change nothing.

## 5. State and persistence

In memory, one per runtime process, all dropped by `reload-init` with the runtime:

- the command, binding, hook, advice, setting, mode, derived-mode and face registries of
  `lisp/runtime/api.rkt` (runtime.md says how they are sent again to a new core);
- the match data, one entry per principal that has matched (`match-data-by-principal` in
  `library.rkt`, never cleared while the runtime lives; R107, R111);
- the overlay and progress-reporter counters, and each overlay's properties (in the overlay
  value);
- the `case-fold-search` reading of R19 (one entry);
- each package's `package-of-source` entry (main.rkt);
- the types of settings the runtime asked for with `setting-type`.

The library writes no file. It reads files only through R40 to R42.

## 6. Errors

| Error | Kind | Message | When |
|---|---|---|---|
| Not a position | contract | "WHO: contract violation expected: a position (an exact positive integer, 1 the buffer's start)" | R2 |
| Out of range | contract | "WHO: args out of range" with position, point-min, point-max | R2 |
| Bad regexp (string, Lisp buffer) | `exn:fail:user` | "WHO: Invalid regexp "RE"" | R17 |
| Bad regexp (core buffer) | `exn:fail:edom` `bad-input` | "Invalid regexp: ..." | R17 |
| Search too long | `exn:fail:edom` `search-too-long` | "the search took longer than 100 ms and was stopped" | R30 |
| Search failed | `exn:fail:user` | "Search failed: "WHAT"" | R28 |
| No match to replace | `exn:fail:user` | "replace-match: no match to replace" | R25 |
| Group did not match | `exn:fail:user` | "replace-match: group N did not match" | R25 |
| No buffer named | `exn:fail:user` / `exn:fail` | "with-current-buffer: no buffer named "X"", "switch-to-buffer: no buffer named "X"", "kill-buffer: no buffer N" | R9, R12 |
| No core | `exn:fail` | "WHO: no connection to the core", "WHO: no connection to the core's tree", "symbol-value: no connection to the core to read NAME" | R9, R13, R60 |
| No reader | `exn:fail:edom` `not-running` | "nothing here can wait for the owner's answer to a prompt" | R73 |
| Quit | `exn:fail:edom` `quit` | "Quit" (as the reader raises it) | R73 |
| No region | contract | "WHO: The mark is not set now, so there is no region" | R82 |
| Wrong arity | contract | "NAME: takes N argument(s)[, and has no #:interactive to read them]" | R57 |
| Unknown interactive code | contract | "WHO: an interactive code is s (string), n or N (number), ..." | R58 |
| Command error | `control-error` (to the core) | the body's message | R59 |
| Run-command refused | `exn:fail:edom` with the core's kind | the core's message | R60 |
| Not a setting | `exn:fail:user` | "symbol-value: NAME is not a setting or a variable" | R69 |
| Not a list | `exn:fail:user` | "add-to-list: NAME is not a list: V" | R70 |
| Bad setting type | `exn:fail:user` | "WHO: T is not a setting type: bool, int, number, string, path, size, value, (choice a ...), (list-of TYPE), (or TYPE ...), (cons A B)" | R68 |
| DEPTH given | contract | "add-hook: DEPTH is not supported: give #f" | R83 |
| Local hook outside a buffer | `exn:fail` | "WHO: a local hook is the current buffer's: in a command, or inside with-current-buffer" | R83 |
| Bad advice | contract | "advice-add: HOW is :around, ..." / "the depth property is an integer from -100 to 100" | R91 |
| Unsupported face attribute | `exn:fail` | "defface: FACE: edom does not draw ATTR (...)" | R38 |
| Guard refusal | `exn:fail` | "WHO: package NAME may not use PATH (the owner was asked)" | R43 |
| Confined | `exn:fail` | "NAME may not WHAT: it may query, edit and run commands, not leave code behind (decision 0070)" | R100 |
| Syntax errors | `exn:fail:syntax` | e.g. "effect class must be one of pure, local, reversible, external", "a minor mode's name ends in -mode", "keys and commands come in pairs", "takes names and values in pairs: (setopt NAME VALUE ...)" | R56, R57, R63, R66, R87, R89 |

## 7. Security

- **Principal**: the code that calls (R98). The owner's init files and commands act as the
  owner; a guarded package's code as that package; remote control as a confined principal.
- **Grants checked**: file reads go through the Racket security guard of the calling thread
  (R43); network and programs are not reachable from this library except `start-process`,
  which the core checks against the package's grants and the command's effect class (R97).
  Effect classes of everything run with `run-command` are checked by the core.
- **Untrusted input**: regexps reach the core's thread bounded by R17 (64 KiB, compiled size
  limits) and R30 (100 ms); a string regexp is compiled in the runtime, off the editor's
  thread. Faces a guarded package defines are bounded by the core (a package's own faces,
  colours that stand out, a bounded count: `lisp/runtime/tests/face-guard-test.rkt`).
  `getenv` gives guarded code no secrets (R44).
- **Attackers** (threat model): a guarded control-Lisp package, a fetched Lisp package and
  remote control's `eval` call this library. They cannot read the owner's files (R43, guard
  only), the environment's secrets (R44), the owner's match data (R107, R111), a secret being
  typed (R113), or run native commands off their allow-list (R115, R124, the core); they
  can match a string regexp with no step bound (R110, D16) and read files into memory
  without bound inside their own directory (R112). Through the registries the runtime
  shares (R118 to R126), the second pass of 2026-11-21 found that they can today: panic the
  editor's thread and drop every timer with one huge REPEAT (D17), take over the owner's
  Lisp commands (D18), read the owner's top-level variables (D19), take the owner's hook
  functions and advice and remove them (D20), mint a principal over a directory of their
  choosing with `elisp-package` (D21), show a buffer of theirs in the owner's window (D22),
  and ask for a password in a prompt that does not say who asks (D23).
  The third pass (2026-11-22) found that they can still advise any function the owner's
  files define, reading its arguments and choosing its value (R127, D24), and fill the
  timers the owner needs (R130, D26).

## 8. Performance

- **P1** A loop of `string-match` in one command MUST read `case-fold-search` from the core
  once (R19). Test: control-test "a command reads case-fold-search once, and again after it
  runs a command".
- **P2** `word-at` and the scans near their start cost two round trips, `point-max` (unless
  known) and one `buffer-substring` (R8). Test: commands-test "upcase-word-at-point costs two
  round trips and one transaction".
- **P3** A buffer search never copies the buffer to the Lisp (it is a query), and costs one
  round trip per match; the core keeps 32 compiled regexps. Test:
  `core/src/lisp_text.rs::tests::compiled_regexps_are_kept_and_the_oldest_dropped`; the loop's
  cost is measured by `core/src/lisp_text.rs::tests::measure_search_loop` (no bound asserted).
- **P4** A search holds the editor's thread at most 100 ms (R30). Unchecked by a test.

## 9. Conformance

Paths: `CT` is `lisp/control/tests/control-test.rkt`, `RT/` is `lisp/runtime/tests/`, `IT/`
is `tests/integration/tests/`, `LT` is `core/src/lisp_text.rs::tests`.

| Rule | Test |
|---|---|
| R1 | CT "point, goto-char, insert, delete-region, buffer-substring, char-after: 1-based (decision 0130)" |
| R2 | CT same (contract errors; "args out of range") |
| R3 | CT same (goto-char 99) |
| R4 | CT same (delete-region 4 2, 3 3; buffer-substring 4 2) |
| R5 | CT same (insert "A" "" "BC" #\D; insert 'x refused) |
| R6 | CT same (char-after, char-before on "aλ") |
| R7 | CT "word-at: the word around or after a position"; CT "word-char? is letters and digits" (a combining mark) |
| R8 | CT "scans extend their window for long runs"; RT/commands-test "upcase-word-at-point on a word longer than the scan window" |
| R9 | CT "with-current-buffer needs the core" (the no-core error only) |
| R10 | CT "save-excursion puts point back where it was, moved by the edits before it"; IT/emacs_pieces.rs::with_current_buffer_edits_another_buffer_and_save_excursion_keeps_its_point |
| R11 | CT "file names, and with-temp-buffer with a file's text" |
| R12 | CT "run-command takes a command or a name, and the buffer helpers go through it"; RT/protocol3-test "a command makes, lists, shows and kills buffers" |
| R13 | RT/tree-test "a command reads and edits the tree, in the same batches as its text edits", "without a core the tree API raises" |
| R14 | CT "run-command takes a command or a name, ..." (element-start 1-based); RT/protocol3-test "elements by role or name arrive in one query, with a cursor when there are more" |
| R15 | Partly: CT "string regexps and the match data"; elisp-lite's regexp tests (elisp-lite.md) |
| R16, R108 | LT::a_regexp_means_in_a_core_buffer_what_it_means_in_a_string |
| R17 | LT::a_regexp_too_long_or_too_large_is_refused_not_built (core side); string side unchecked |
| R18 | CT "string regexps and the match data" (folds; off when the setting is #f) |
| R19 | CT "a command reads case-fold-search once, and again after it runs a command" |
| R20 | Partly: CT "buffer searches move point and set the match data, 1-based"; `string-match-p` and `looking-at-p` leaving the data unchecked |
| R21 | CT "string regexps and the match data"; CT "buffer searches move point and set the match data, 1-based"; `match-data`'s form unchecked |
| R22 | CT same two |
| R23 | CT "string regexps and the match data" (answers); negative START and the contract errors unchecked |
| R24 | CT "string regexps and the match data" (\2\1, o+); function REP, SUBEXP, START unchecked |
| R25 | CT "buffer searches ..." (buffer loop), CT "string regexps ..." (STRING); IT/lisp_library.rs::searches_lines_properties_overlays_and_timers (`b\1r`); the case rule and the two errors unchecked |
| R26 | CT "buffer searches move point and set the match data, 1-based"; IT/lisp_library.rs::searches_lines_properties_overlays_and_timers (backward) |
| R27 | CT "buffer searches ..." (COUNT 2, BOUND 3); negative COUNT unchecked |
| R28 | CT "buffer searches ..." (Search failed; t; 'move) |
| R29 | CT "buffer searches ..." (looking-at, looking-back); LT::looking_at_sees_the_character_before_point, LT::looking_back_takes_the_match_that_starts_latest |
| R30 | LT::compiled_regexps_are_kept_and_the_oldest_dropped (the 32); the 100 ms budget unchecked |
| R31 | CT "lines as Emacs counts them"; LT::forward_line_counts_as_emacs_does |
| R32 | CT "lines as Emacs counts them" |
| R33 | CT "lines as Emacs counts them"; IT/lisp_library.rs::searches_lines_properties_overlays_and_timers |
| R34 | CT "lines as Emacs counts them" |
| R35 | IT/lisp_library.rs::searches_lines_properties_overlays_and_timers (font-lock-keyword-face); the other mappings and the no-op cases unchecked |
| R36 | Unchecked |
| R37 | Unchecked in the control Lisp |
| R38 | CT "defface sends a face with its colours for light and dark themes"; IT/lisp_library.rs::defface_defines_a_face_drawn_in_the_themes_colours; CT "defface maps Emacs's font-lock faces and reads flags under a display"; the refused attribute unchecked |
| R39 | IT/lisp_library.rs::searches_lines_properties_overlays_and_timers (make-overlay, overlay-put face, overlay-start/end, moved by edits); move-overlay, after-string, delete-overlay unchecked |
| R40 | CT "file names, and with-temp-buffer with a file's text" (file-exists-p, file-directory-p); file-regular-p, file-readable-p unchecked |
| R41 | CT same (MATCH); FULL and NOSORT unchecked |
| R42 | CT same |
| R43 | RT/package-test "a package may not read the owner's files, and the core is told", "a package reads and writes its own directory", "what the owner grants holds from then on" (the guard itself, not these functions by name) |
| R44 | CT "file names, ..." (getenv PATH, owner); the guarded environment: RT/package-test (SEC-0092 cases, not `getenv` by name) |
| R45 | CT "file names, and with-temp-buffer with a file's text" (expand-file-name "../x", directory, nondirectory, extension, sans-extension, as-directory); `~`, PERIOD, directory-file-name, absolute-p, abbreviate unchecked |
| R46 | IT/lisp_library.rs::searches_lines_properties_overlays_and_timers (a 0.2 s timer inserts); idle timers and the contract errors unchecked |
| R47 | Unchecked |
| R48 | CT "arithmetic as Emacs's" (/ 7 2, -7 2, 7 2.0, divide by zero); characters unchecked |
| R49 | CT "arithmetic as Emacs's" (%, mod, floor 7 2, round 2.5 and 3.5, truncate); CT "the library's numbers and sequences as Emacs's (string-to-number, nth, elt, seq, number-sequence, random)" (random) |
| R50 | CT "setopt sets the core's and the packages' settings, saying where" (13.5, list, #f, lambda refused) |
| R51 | CT "hash tables, vectors and sequences" |
| R52 | CT "hash tables, vectors and sequences" (length, sort of list and vector, seq-filter with '()) |
| R53 | CT "hash tables, vectors and sequences" (nth 5, number-sequence, aref/aset) |
| R54 | CT "string regexps and the match data" (split-string default and ",") ; TRIM unchecked |
| R55 | Unchecked |
| R56 | CT "define-command registers name, effect, docstring and source"; CT "define-command checks its syntax at expansion time" |
| R57 | CT "a command with arguments takes them, or reads them as #:interactive says" |
| R58 | CT "a command with arguments takes them, ..."; CT "the interactive codes f, F, D, c, d, i and N read what Emacs's do (decision 0095)" |
| R59 | CT "errors in a command body are reported with kind control-error" |
| R60 | CT "run-command takes a command or a name, and the buffer helpers go through it"; RT/protocol3-test "run-command flushes queued edits first, ...", "a refused or failing command raises its error kind, which a command may catch", "a command that prompts returns at once, its prompt open, with the command's value" |
| R61 | CT "commands read the prefix argument and the args from the invoke context" |
| R62 | CT "keymaps by Emacs's names, and evil-define-key" |
| R63 | CT "a command is a value, a symbol or a string wherever one is expected"; CT "configuration forms bind keys, name them and run settings (decision 0035)" |
| R64 | CT "configuration forms bind keys, ..."; CT "localleader binds in a mode's localleader map; evil-mode runs the mode (0142, 0143)" |
| R65 | CT "keymaps by Emacs's names, and evil-define-key" |
| R66 | CT "setopt sets the core's and the packages' settings, saying where" |
| R67 | CT same (setq-local fill-column 72, no tree) |
| R68 | CT "define-setting declares a typed setting and binds its name to its value"; CT "a package's settings are named PACKAGE-NAME (decision 0133)"; CT "define-setting takes a pair type; program is not a type it sends" |
| R69 | CT "symbol-value reads a setting, else a variable"; IT/lisp_prompts.rs::choices_read_back_as_symbols_and_lighters_show_in_the_mode_line |
| R70 | IT/emacs_pieces.rs::a_derived_mode_chains_to_its_parents_and_files_get_it_from_auto_mode_alist; the "not a list" error unchecked |
| R71 | CT "message says a line"; IT/lisp_prompts.rs::message_returns_its_text |
| R72 | CT "progress reporters run the core's commands (decision 0102)" |
| R73 | CT "the readers check what they are given"; CT "condition-case catches quit, and error does not"; RT/minibuffer-test "leaving the prompt is quit: the command ends with it, or catches it", "a pure command may not ask, nor may code outside a command, and one prompt is open at a time"; the generation increase: CT "a command reads case-fold-search once, ..." (after a command only) |
| R74 | CT "the readers return the owner's answer to the code that asks" |
| R75 | CT same; CT "completing-read takes an alist or a hash table; read-number takes what Emacs's reader does"; RT/minibuffer-test "candidates, a match required and y-or-n go on the wire as given"; IT/lisp_prompts.rs::completing_read_returns_the_candidate_and_interactive_reads_arguments |
| R76 | CT "the readers return the owner's answer to the code that asks"; IT/lisp_prompts.rs::y_or_n_p_yes_or_no_p_and_read_number |
| R77 | CT "the readers return the owner's answer to the code that asks"; CT "completing-read takes an alist or a hash table; read-number takes what Emacs's reader does"; IT/lisp_prompts.rs::y_or_n_p_yes_or_no_p_and_read_number |
| R78 | CT "read-passwd, read-file-name, read-directory-name, read-char and read-buffer (decision 0094)"; RT/minibuffer-test "read-passwd's, read-file-name's and read-char's kinds and fields go on the wire" |
| R79 | CT same; RT/minibuffer-test same |
| R80 | CT same; RT/minibuffer-test same |
| R81 | CT "read-passwd, read-file-name, ... and read-buffer (decision 0094)" |
| R82 | CT "a command with arguments takes them, or reads them as #:interactive says" (code r) as far as it uses the region; the no-region error unchecked |
| R83 | CT "a local hook needs a buffer, and belongs to it"; RT/tree-test "add-hook runs a function on a named event with its arguments; remove-hook stops it" |
| R84 | CT "a local hook needs a buffer, and belongs to it" |
| R85 | CT "a minor mode's name reads it and runs it; #'NAME and a quoted name are commands" |
| R86 | CT "after-change-functions hear a transaction, read with accessors" |
| R87 | CT "define-minor-mode declares a mode whose body runs in its command (decision 0123)" |
| R88 | CT "a minor mode's name reads it and runs it; #'NAME and a quoted name are commands" |
| R89 | CT "define-derived-mode declares a major mode with its parent, name and layer" |
| R90 | IT/emacs_pieces.rs::a_derived_mode_chains_to_its_parents_and_files_get_it_from_auto_mode_alist (as used); unchecked directly |
| R91 | CT "advice-add on a function this Lisp defined runs around every call to it"; IT/lisp_prompts.rs::advice_combinators_and_depth |
| R92 | CT "advice combines as Emacs's: the newest outermost, :after keeps the value"; CT "an advisable function keeps its name and arity, so hooks still see them"; IT/emacs_pieces.rs::advice_runs_around_a_native_command_until_disabled_removed_or_reloaded, ::a_lisp_function_is_advised_where_it_is_called |
| R93 | CT "advice the core says is off does not run"; advice-member-p and advice-mapc unchecked |
| R94 | CT "define-package declares the file loaded as a package" |
| R95 | Unchecked |
| R96 | CT "elisp-package loads an Elisp library whose commands a configuration binds" |
| R97 | RT/process-test "a command starts cat, writes to it, and the callbacks insert what it printed", "line mode hands over whole lines, and a kill ends with no status", "a command that is not external may not start a program; unknown programs and processes fail" |
| R98 | RT/package-test "a procedure a package leaves to others runs as the package"; init/tests/remote-control-test "it runs as the principal, not as the owner" |
| R99 | Unchecked (the counters and the registry) |
| R100 | lisp/init/tests/remote-control-test.rkt "it may not leave code behind" (some of the forms) |
| R101 | CT "a search bound on the wrong side of point is an error" |
| R102 to R105 | CT "the library's numbers and sequences as Emacs's (string-to-number, nth, elt, seq, number-sequence, random)" (R105's reseeding: only its answer), CT "number-sequence and string-to-number as Emacs's" (R102, R104) |
| R106 | CT "replace-regexp-in-string keeps the case of what it replaces unless FIXEDCASE" |
| R107 | CT "each principal has its own match data, and the owner one" |
| R109 | `core/src/timers.rs::tests::a_repeat_is_at_least_the_minimum_and_timers_are_capped`; `core/tests/principals.rs::a_timer_runs_only_its_starters_own_function`, `core/tests/principals.rs::a_guarded_package_holds_at_most_a_hundred_timers` |
| R110 | `lisp/control/tests/control-test.rkt::"a string regexp longer than 64 KiB is refused as invalid"` (the length; the break unchecked) |
| R111 | CT "each principal has its own match data, and the owner one" |
| R112 | CT "file names, and with-temp-buffer with a file's text" (the read); the oversized text unchecked |
| R113 | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody` |
| R114 | RT/face-guard-test "a guarded package defines its own faces and not others'", "a guarded package's colours must stand out from the background", "a guarded package's faces are bounded" |
| R115 | `core/tests/principals.rs` (each family from a guarded package's command, timer and hook) |
| R116 | CT "define-setting takes a pair type; program is not a type it sends"; edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can |
| R117 | CT "condition-case matches Emacs's error symbols and their parents"; `invalid-regexp` from a buffer search untested (control-language.md D1) |

| R120 | `lisp/control/tests/principals-test.rkt::"a guarded package reads none of the owner's variables and replaces none"` |
| R121 | `lisp/control/tests/principals-test.rkt::"a guarded package sees and removes only its own hook functions"`, `::"a guarded package removes and lists only its own advice"`; `lisp/init/tests/remote-control-test.rkt::"a value a package made prints as remote control, not as the owner (SEC-0081)"` |
| R122 | `lisp/control/tests/principals-test.rkt::"a guarded package may not load an Elisp package"` |
| R118 | `core/tests/principals.rs::a_timer_of_any_length_neither_panics_nor_is_kept` |
| R119 | `core/tests/principals.rs::a_guarded_package_takes_over_no_other_principals_command_or_mode`, `lisp-host/src/host.rs::principal_tests::a_guarded_package_redefines_no_command_of_the_owners`, `lisp/control/tests/principals-test.rkt::"a guarded package does not take over another principal's command"` |
| R125 | `core/tests/principals.rs::a_prompt_another_principal_opens_says_whose_it_is` (the label and the history; the file prompt's directories unchecked, D23) |
| R126 | `CT::"a regexp's length is counted in bytes, and split-string's are checked too"` (the caches' source bound unchecked) |
| R123, R124 | Untested (added in the second pass of 2026-11-21; each has a divergence but R124) |

**Rules no test checks yet**: R16, R36, R37, R47, R55, R95, R99, R123, R124; and in part R126, R15, R17
(string side), R20, R21, R23, R24, R25 (errors), R27 (negative COUNT), R30
(budget), R35, R39, R40, R41, R45, R46, R48, R54 (TRIM), R70 (error), R82
(error), R90, R93, R100.
Of the rules added on 2026-11-21: R110 untested; R111, R112, R117 in part (4 of 9).
Of the third pass's (2026-11-22): R127, R128, R129 and R130 untested (4 of 4).

| Rule | Test |
|---|---|
| R127 | `lisp/control/tests/principals-test.rkt::"a guarded package advises only its own functions, and advice keeps to its function"` |
| R128 | `lisp/control/tests/principals-test.rkt::"a guarded package advises only its own functions, and advice keeps to its function"` (a name several files define: the caller's own, else the one definer's; the owner's code takes the first, unsaid) |
| R129 | `core/src/timers.rs::tests::a_timer_counts_the_time_the_machine_slept` |
| R130 | untested (D26) |

Of the fourth pass's (2026-11-22): R131 untested.

| Rule | Test |
|---|---|
| R131 | untested (D27) |
| R132, R133, R134, R140 | IT/lisp_builds.rs::compilation_start_runs_a_program_into_its_buffer_and_ends_in_a_function |
| R135, R136, R137, R138 | IT/lisp_builds.rs::a_packages_locations_are_next_errors_and_its_list_visits_them |
| R139, R141, R142 | IT/lisp_builds.rs::a_buffer_says_its_locals_its_file_and_its_project |
| R143, R146 | IT/lisp_builds.rs::compilation_start_runs_a_program_into_its_buffer_and_ends_in_a_function (`display-buffer`), IT/lisp_builds.rs::a_packages_locations_are_next_errors_and_its_list_visits_them (`pop-to-buffer`): each as a guarded package; `pdf-sync-forward` is checked by edom-latex's tests (its spec R40) |
| R143 (`#:beside`) | IT/lisp_builds.rs::a_buffer_is_shown_beside_another_in_that_ones_workspace, `core/tests/windows.rs::a_buffer_shown_beside_another_opens_wide_whatever_it_says` |
| R147 | IT/lisp_builds.rs::executable_find_answers_a_program_on_the_project_path_and_runs_nothing |
| R148 | IT/lisp_builds.rs::a_package_gives_its_own_prompt_candidates_as_its_input_changes (another's prompt and a secret included; the bound of 1,000 untested) |
| R144, R145 | CT "string-search finds a string without folding case; plist-get reads a property list", CT "define-function takes Emacs's &optional, nil when not given, and &rest" |

### Tests to tag

Cited but not yet carrying a `spec:` comment for the rule (tests are not changed in a docs
pass): the tests the table cites for R109 (the hundred timers), R111, R112, R113, R114,
R116 and R117.

## 10. Divergences

- **D3** `replace-match`'s case rule (R25) is simpler than Emacs's (which looks at each
  word's initial).
- **D6** `insert-file-contents` takes BEG and END as character offsets where Emacs takes
  bytes, and ignores VISIT and REPLACE (R42). `expand-file-name` resolves against the
  process's current directory, not the buffer's `default-directory`. `insert` answers
  `(void)`, not nil.
- **D12** `get-text-property` answers the wire's string (`"bold"`) for a property put as a
  symbol (`'bold`), so `(eq (get-text-property p 'face) 'bold)` is false where Emacs's is
  true.
- **D13** `put-text-property` and its kin do nothing, silently, in a Lisp buffer and outside
  an invoke (R35, R11); Emacs's would put the property. `make-overlay`'s BUFFER argument is
  ignored (R39), so an overlay of another buffer is made in the current one.
- **D14** Resolved (leftovers): the match data is keyed by the guarded package, or `#f` for every owner's package and for code outside any (`current-match-box`, `lisp/control/library.rkt`); "each principal has its own match data, and the owner one" (`lisp/control/tests/control-test.rkt`).
- **D15** Resolved (security round 2): a guarded principal holds at most 100 of the 1000
  timers (`core/src/timers.rs:30`, `:280-290`); R109 now says so.
- **D16** R110: a string regexp is now at most 65,536 characters (`compile-regexp` in
  `lisp/control/library.rkt`, `compile` in `lisp/control/text.rkt`), but Racket's
  backtracking matcher has no step bound: `(string-match "\\(a*\\)*b" (make-string 40
  ?a))` runs until cancelled. Only the core's searches have R17's and R30's bounds.
  Reopened in the second pass (R110, R126); resolved for those in the third round (2026-11-22): the bound counts bytes (`string-utf-8-length`), `split-string` compiles through `compile-regexp`, and the caches are cleared once their source passes 16 Mi characters. As found: the bound counts characters, not bytes
  (`lisp/control/library.rkt:371`, `lisp/control/text.rkt:17`: `string-length`, so up to
  256 KiB of UTF-8, and the message says "characters"); `split-string` compiles SEPARATORS
  and TRIM with `compile-emacs-regexp` directly (`lisp/control/library.rkt:292`, `:303`),
  past the bound and with elisp-lite's error rather than R17's; and the caches
  (`lisp/elisp-lite/regexp.rkt:273-292`) are bounded by count only: 2 x 4,000 keys of up to
  65,536 characters, about 2 GiB of keys, shared by every principal.
- **D17** Resolved (security round 3, SEC-0138), reproduced: `seconds` refuses more than 1,000,000,000 seconds (`MAX_TIMER_SECONDS`), `timer_start_for` cuts what it is given to that, the repeat is added with `checked_add`, and `auto-save-timeout` and `auto-revert-interval` are cut likewise. Tested: `core/tests/principals.rs::a_timer_of_any_length_neither_panics_nor_is_kept`. As first found: R118: `(run-with-timer 0 1e19 #'ignore)` from any principal (timers are on the
  allow-list) panics the editor's thread. The library sends `1e+19`
  (`lisp/control/main.rkt:2693-2697` bounds nothing above); the core takes it
  (`core/src/timers.rs:67`, `Duration::from_secs_f64`, which itself panics from 2^64
  seconds) and, when the timer is due, adds it to an `Instant` unchecked
  (`core/src/timers.rs:226`, `t.due + repeat`), which panics for more than 2^63 seconds;
  `run_due_timers` has by then taken every timer out of the list
  (`core/src/timers.rs:185`, `std::mem::take`), so every principal's timers are lost with
  it. An integer SECS near 2^63 panics at once (`core/src/timers.rs:65`, `:119`, `now +
  after`); `:170`, `:171` and `:187` add unchecked too. Repeated, the panics put the window
  in degraded mode ([shell/app.md](../shell/app.md)). The same unchecked conversion is in
  `core/src/auto_save.rs:269` and `core/src/auto_revert.rs:396` (owner-set settings;
  core/files.md's).
- **D18** Resolved (security round 3, SEC-0133), reproduced: the host asks `lisp_may_define_command` and the runtime's `register-command!` refuses likewise; modes are held by `define_lisp_mode` and `define_lisp_major_mode`. The kind is `not-allowed` with spec/input/commands.md R94's message, which this file's R119 (`effect-denied`) disagrees with; R94's is the one met. Tested: `core/tests/principals.rs::a_guarded_package_takes_over_no_other_principals_command_or_mode`, `lisp-host/src/host.rs::principal_tests::a_guarded_package_redefines_no_command_of_the_owners`. As first found: R119: the core and the runtime let any principal replace a Lisp command: the host
  refuses only native names (`lisp-host/src/host.rs:1423-1458`) and the runtime's
  `register-command!` replaces the entry and gives the command to the new package
  (`lisp/runtime/api.rkt:1088-1095`). A guarded package that defines the name of a command
  of the owner's init file takes the owner's key for it, and, the command now being its
  own, may advise it ([input/settings-hooks-modes.md](../input/settings-hooks-modes.md)
  R76's check passes).
- **D19** Resolved (security round 3, SEC-0132), reproduced: `symbol-value` run by a guarded
  principal answers only its own variables, and a guarded principal's `define` replaces no
  other principal's record (`variables.rkt`, `may-replace?`). Tested: `principals-test.rkt`
  "a guarded package reads none of the owner's variables and replaces none". As first found:
  R120: `symbol-value` falls back to `lookup-variable` for every caller
  (`lisp/control/main.rkt:1251-1260`) and the registry is one table by name with no
  principal (`lisp/runtime/variables.rkt:26-32`): `(symbol-value 'my-api-key)` in a guarded
  control-Lisp package answers the owner's init file's `(define my-api-key "...")`, and a
  package's `(define my-api-key ...)` replaces the owner's record.
- **D20** Resolved (security round 3, SEC-0132), reproduced: `hook-functions`, `remove-hook`,
  `advice-remove` and `advice-mapc` see only the caller's own entries when the caller is a
  guarded principal (`api.rkt`, `own-or-owner?`), and advice names are per package. Tested:
  `principals-test.rkt` "a guarded package sees and removes only its own hook functions", "a
  guarded package removes and lists only its own advice". As first found: R121:
  `hook-functions` answers every principal's procedures
  (`lisp/runtime/api.rkt:880-886`), `remove-hook` removes any entry that matches
  (`:863-876`), `advice-remove` any piece (`:974-989`) and `advice-mapc` hands out every
  piece's procedure (`:1000-1005`). `(for-each (lambda (f) (remove-hook
  'timer-event-handler f)) (hook-functions 'timer-event-handler))` in a guarded package
  stops the owner's timers (the core drops a timer whose function is gone, R109).
- **D21** Resolved (security round 3, SEC-0132), reproduced: `load-elisp-package` refuses
  every guarded principal with R122's message. Tested: `principals-test.rkt` "a guarded
  package may not load an Elisp package". As first found: R122: `load-elisp-package` refuses only a confined principal
  (`lisp/control/main.rkt:1299-1309`, `check-unconfined!`); `elisp-package-load` then makes
  a new guarded principal named by the path with that path's directory as its own, read and
  write (`lisp/elisp-lite/package.rkt:172-198`, `lisp/runtime/package.rkt:590-602`). A
  guarded package can so run the Elisp of any directory holding a `.el` file, an untrusted
  checkout included, as a principal that writes there.
- **D22** R123: `create-buffer` carries no principal and is held only to the invoke's
  effect class (`lisp-host/src/host.rs:1834-1866`); `create_named_buffer` shows the buffer
  with `switch_to_buffer` for anyone (`core/src/remote.rs:84-85`) and counts nothing, though
  the native `switch-to-buffer` is refused to a guarded principal.
- **D23** In part (security round 3, SEC-0137): a prompt another principal opens is shown as `[NAME] PROMPT` (a secret too) and its history is its own (`NAME:HISTORY`). Tested: `core/tests/principals.rs::a_prompt_another_principal_opens_says_whose_it_is`. Still open: a file prompt's completion lists what the core reads, not what the principal's guard lets it. As first found: R125: a Lisp prompt's text is shown as the runtime sent it, cleaned and cut but not
  attributed (`core/src/lisp_read.rs:167`); HISTORY is any name (`:210-212`); a file prompt
  completes from `file_read`'s directory as the core, whoever opened it (`:188-191`).
- **D24** Resolved (SEC-0151): `advice-add` of a function finds whose function it goes on before keeping the piece (`advice-target`): the caller's own when its file defined one, else the one file's that did; a guarded caller is refused (`not-allowed` "P may advise only its own functions: F is another's", or "... is defined by more than one file"). Each function `make-advisable` made runs only the advice whose target is its own file's (`function-advice KEY DEFINER`). The owner's code advising a name several files define takes the first and does not say so (R128's "say which" unmet). As found: (third pass, 2026-11-22) R127, R128: a guarded package advises any function of
  the owner's. `advice-add` (`lisp/runtime/api.rkt:966-989`) checks only that the caller is
  not confined, then keeps the piece in the runtime's one `advice` list keyed by the
  function's bare name (`key`, `:969`); `function-advice` (`:1068-1074`) runs every piece of
  that name on every call of every function `make-advisable` made under it (`:1078-1088`;
  each top-level `define` without keyword formals is one, `lisp/control/main.rkt:803-824`);
  `combine-advice` (`api.rkt:1044-1065`) hands the piece the arguments and the original's
  value and returns what the piece returns to the owner's caller. The core's check
  (`core/src/advice.rs:139-152`) is for `AdviceKind::Command` only, and the runtime does not
  wait for the core's answer before it runs the piece. The tests cited for R121
  (`lisp/control/tests/principals-test.rkt::"a guarded package removes and lists only its
  own advice"`) advise a command and check removal and listing, not adding. Found by
  reading; not reproduced.
- **D25** (third pass) R129: Resolved (fourth round): as Emacs's timers, kept in wall-clock time, a plain timer counts the time the Mac slept: `run_due_timers` reads macOS's `CLOCK_MONOTONIC` (which counts sleep and never goes back) beside `Instant` and moves every plain timer's due time earlier by the sleep found (`timers_account_sleep`), so a timer due during a sleep runs once at wake; waking counts as input for the idle timers. The wall clock is still never read. As found: the core's timers are kept in `std::time::Instant`
  (`core/src/timers.rs:52`, `:132`, `:178`, `:198`), which on macOS is `CLOCK_UPTIME_RAW`
  and stops while the Mac sleeps: a one-hour timer started before eight hours of sleep runs
  about an hour after waking, not at wake. Nothing notes waking for idle timers. The
  wall-clock side (no due time moves with the wall clock) holds already.
- **D26** (third pass) R130: `timer_start_command` (`core/src/timers.rs:300-322`) counts
  every principal's timers against one `MAX_TIMERS` (1,000) after each principal's 100, so
  ten guarded packages holding 100 each make the owner's next `run-with-timer` fail with
  `timer-start: there are 1000 timers already`. `ADVICE_MAX` (64, `core/src/advice.rs:110`,
  `:154-170`) counts every principal's pieces on one function together likewise.

Fourth pass (2026-11-22). Checked against the code: D24's cited test exists and the
refusal text is the one R127 names. Not reopened.

- **D27 (R131).** The control Lisp's `insert-file-contents` (`lisp/control/main.rkt:2660-2667`)
  reads with `call-with-input-file` and `directory-files` (`:2650-2657`) with
  `directory-list`; neither goes through `current-file-broker` (`lisp/runtime/api.rkt:105`),
  which only elisp-lite's functions use. In the sandbox a guarded control-Lisp package's
  read of a granted directory fails with the OS's EPERM. Found by reading.

Ninth pass (2026-11-24). No divergence of this file was marked resolved in round 8. Round
8's change to the buffer backend (`make-protocol-backend`'s `query`,
`lisp/runtime/client.rkt:923-928`) names `(or (current-invoke-id) invoke-id)` in every
query; a thread the command started keeps naming the invoke after it has ended, which the
host answers for its floor rather than refusing (principals D26).

- **D28 (R98, R115; high).** R98 does not hold for a hook's function in the owner's
  runtime: a hook's run carries no principal, and `buffer-substring`, `insert` and the other
  buffer functions send `query` and `ops` with no package, so a guarded package loaded from
  the owner's directories (`#:load-path`) acts as the owner from `post-command-hook` or
  `after-change-functions`, and so does `read-from-minibuffer` there, whose package is sent
  only outside an invoke (`lisp/runtime/client.rkt:457`). The rule and the code are
  [principals](../security/principals.md) R57, D26. R115's test (`core/tests/principals.rs`,
  "each family from a guarded package's command, timer and hook") runs the hook family in
  the core with the principal given, never through the host, so it could not see this
  (principals D28). Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D28** Resolved (principals SEC-0166, R57): `ops`, `query`, `read-from-minibuffer` and
  `run-command` name the package whose code makes them, the buffer backend one package's
  operations per batch, and a query of an ended invoke is refused. Tested through the real
  runtime: `tests/integration/tests/boundary.rs::a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package`.
