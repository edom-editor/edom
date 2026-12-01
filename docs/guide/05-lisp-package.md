# Writing a package in Lisp

A package is a file of the control Lisp that declares itself with `define-package`. It can
define commands, settings, keys, hooks, modes and advice, everything an init file can, and
edom keeps track of what it made: disabling the package takes all of it away, and enabling
it gives it back. This page builds a small package, `jot`, for quick notes in any buffer,
then tests it and publishes it for `use-package`.

The whole file is `tests/integration/fixtures/guide/jot/jot.rkt`; the sections below go
through it from the top.

## The declaration

```racket
#lang control
;;; jot.rkt --- quick notes in any buffer: the package of docs/guide/05-lisp-package.md.

(define-package jot
  #:version "0.1"
  #:description "Quick notes in any buffer")
```

`define-package` comes first. The version and description are what `list-packages` shows.
`#:depends (dired (bar "0.3"))` would name packages that must be enabled for this one to
be, with a least version for each; a package that `use-package` fetches has them fetched
too when they carry a `#:source`.

## Settings

```racket
;;; Settings: jot-prefix and jot-tags to the user.

(define-setting prefix "- " "What starts each jot." #:type string)
(define-setting tags '("todo" "idea" "question")
  "The tags jot-tagged offers."
  #:type (list-of string))
```

Inside a package, a setting's name gets the package's in front: these are `jot-prefix` and
`jot-tags`, as Emacs names a package's options, and a user sets them with `(setopt jot-prefix "* ")` or `#:custom`, before or
after the package loads. In the package's own code the short name reads the value from the
core each time it is used, so a change applies at once and the package keeps no copy.

## Helpers

```racket
;;; Helpers

(define (jot-line? line) (string-prefix? line prefix))

(define (count-jots text)
  (length (filter jot-line? (string-split text "\n"))))

(define (buffer-text) (buffer-substring (point-min) (point-max)))
```

Plain Racket functions. The language has Racket's strings and lists (`string-prefix?`,
`string-split`, `string-join`, `filter`, `map`, `foldl`, `assoc`) and the buffer API, but no
regular expressions and no search in the buffer, so a package that looks for text reads it
with `buffer-substring` and looks in the string. One `buffer-substring` of the whole buffer
costs one round trip to the core; reading it character by character costs one per 4 KB.

## Commands

```racket
;;; Commands

(define-command (jot-insert text) #:interactive "sJot: "
  "Insert TEXT as a jot, on a line of its own."
  (insert prefix text "\n"))

(define-command jot-tagged
  "Insert a jot with a tag, read with completion."
  (define tag (completing-read "Tag: " tags nil t))
  (define text (read-string (format "Jot (%s): " tag)))
  (insert prefix "[" tag "] " text "\n"))

(define-command jot-clear
  "Delete every jot of this buffer, after asking."
  (define text (buffer-text))
  (define n (count-jots text))
  (when (and (> n 0) (y-or-n-p (format "Delete %s jots? " n)))
    (define kept (filter (lambda (l) (not (jot-line? l))) (string-split text "\n" #:trim? #f)))
    (delete-region (point-min) (point-max))
    (insert (string-join kept "\n"))))

(define-command jot-count #:effect pure
  "Say how many jots this buffer has."
  (message "%s jots" (count-jots (buffer-text))))
```

- `jot-insert` takes an argument. A caller gives it (`(run-command 'jot-insert "milk")`); from
  a key or `M-x` the command reads it as `#:interactive` says, here a string with the prompt
  `Jot: `, shown as `[PACKAGE] Jot: `: a prompt a package opens says whose it is.
- `jot-tagged` asks twice: `completing-read` offers the tags and, with its REQUIRE-MATCH `t`
  (the fourth argument, Emacs's), takes only one of them; `read-string` reads any text. The command waits for each answer;
  the rest of edom does not. `C-g` at either prompt ends the command with `Quit`, and what it
  did before stays; `condition-case` can catch the `quit` instead.
- `jot-clear` asks with `y-or-n-p` before it deletes. Everything it edits is one undo step,
  so one `undo` brings the jots back.
- `jot-count` only reads, so it is `pure`. The others edit, and `reversible` is the default.
  A command that visits files or runs programs is `external`. A command may run only
  commands of its class or below, and `describe-key` names the class.

## A minor mode

```racket
;;; A minor mode with keys of its own

(define-minor-mode jot-mode
  "Keys for jotting."
  #:lighter " Jot"
  (message "jot-mode is %s" (if jot-mode "on" "off")))

(keymap-set jot-mode-map "C-c j" jot-insert)
(keymap-set jot-mode-map "C-c t" jot-tagged)
(evil-define-key 'normal jot-mode-map "g j" jot-insert)
```

The core makes the command `jot-mode` (no argument toggles, a positive one turns it on, zero
or negative off), a setting `jot-mode` that is on or off in each buffer, the hooks
`jot-mode-hook`, `jot-mode-on-hook` and `jot-mode-off-hook`, the keymap `jot-mode-map`, and
an entry in `describe-mode`. The mode line shows ` Jot` after the major mode while it is on.
The keymap is on in the buffers where the mode is, above the major mode's keys, so `C-c j`
runs `jot-insert` there and nowhere else, with evil or without. It has a part for each of
evil's states, `jot-mode-map/normal` and so on, above evil's own keys: `evil-define-key`
binds `g j` there, which in normal state is the mode's while it is on and evil's elsewhere.

The body runs each time the mode is turned on or off, inside the command that did and
before the mode's hooks, with the mode's buffer current, as Emacs's does. In the file that
defines the mode, `jot-mode` says whether it is on in the current buffer. The body may edit
(in that command's undo step), set the buffer's own values with `setq-local` and run
commands; this one only says so.

`#:global #t` makes a mode that is on everywhere or nowhere; `#:keymap` names another layer
or gives Emacs's list of bindings, and `#:after-hook` and `#:init-value` are Emacs's too
(`docs/reference/lisp-api.md`).

## A hook

```racket
;;; A hook: say how many jots a buffer in jot-mode has when it is saved.

(define (report-jots)
  (when jot-mode
    (message "%s jots in %s" (count-jots (buffer-text)) (buffer-name))))
(add-hook 'after-save-hook report-jots)
```

`after-save-hook` runs its functions with the buffer saved current, so `jot-mode` is the
mode's value there and `buffer-text` reads it. A hook function may also edit and run
commands, as a command may; what it edits is an undo step of its own. A package's hooks do
not run while it is disabled.


## Advice

```racket
;;; Advice: jot-clear does nothing outside jot-mode.

(define (only-in-jot-mode . args)
  (or jot-mode
      (begin (message "jot-clear works in jot-mode") #f)))
(advice-add 'jot-clear :before-while only-in-jot-mode '((name . jot-only-in-mode)))
```

`:before-while` runs `only-in-jot-mode` first and the command only if it returned true.
The advice is on `jot-clear` wherever it runs from: a key, `M-x`, another command. It runs
inside the command, so the buffer API reads the buffer it acts on. The name in the last
argument lets a user take it off with `(advice-remove 'jot-clear 'jot-only-in-mode)`. The
advised command keeps its effect class. A package advises only its own commands: advice on
edom's (`kill-current-buffer`) or the owner's is refused (`not-allowed`), since it would
run around a command the owner's keys run; the owner's init file may advise any command. Advice, like hooks, belongs to the package
and does not run while it is disabled.

## Trying it while you write it

Declare the package's directory in your init file:

```racket
(use-package my-tools #:load-path "~/src/my-tools")
```

`#:load-path` reads the directory as it is, with no git. edom asks you to trust its content
before it loads, and asks again whenever the content changes, since the trust is in the
content hash; `M-x reload-init` loads the new version. While writing one command, `C-x C-e`
after its form (or `M-x eval-region` on it) evaluates it in the running edom at once, as an
init file would, without the package around it. `C-h f` on a command shows its docstring
and the file and line that defined it, and `*Messages*` shows a load's errors with their
line.

## Testing it

There is no test runner for a package outside edom's repository yet. In edom's repository a
package is tested end to end with the real runtime, from Rust: `tests/integration/tests/
guides.rs` tests `jot` this way. It loads the package as `use-package` would, in the
sandbox, where every package that is not your own code runs:

```rust
fn jot_session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config.packages = vec![fixtures().join("jot/jot.rkt")];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("jot", &[]));
    let mut s = start(&config, false);
    settle(&mut s, "jot is registered", |s| {
        s.editor.command("jot-insert").is_some()
    });
    s
}
```

and then types keys and answers prompts as a user would:

```rust
    // Its keys are on only in jot-mode.
    assert_eq!(bound(&s, "C-c j"), None);
    mx(&mut s, "jot-mode");
    settle(&mut s, "jot-mode on", |s| {
        s.editor.mode_on("jot-mode", b) == Some(true)
    });
    settle(&mut s, "the body ran", |s| {
        messages(s).contains("jot-mode is on")
    });
    assert_eq!(bound(&s, "C-c j").as_deref(), Some("jot-insert"));
    s.editor.set_evil(true);
    assert_eq!(bound(&s, "C-c j").as_deref(), Some("jot-insert"));
    assert_eq!(bound(&s, "g j").as_deref(), Some("jot-insert"));
    s.editor.set_evil(false);

    // #:interactive reads the text.
    press(&mut s, "C-c j");
    settle(&mut s, "the prompt", |s| {
        package_prompt(s).as_deref() == Some("Jot: ")
    });
    answer(&mut s, "buy milk");
    settle(&mut s, "the jot", |s| text_of(s, b) == "Plan\n- buy milk\n");
```

`settle` serves the runtime until a condition holds: a Lisp command runs off the editor's
thread, so a test waits for what it does rather than assuming it is done. The rest of the
test checks the setting, the hook, the advice, `jot-clear`'s undo step, and that disabling
the package takes its commands, keys and advice away. Run it with `cargo test -p
edom-integration --test all -- guides::` inside `nix develop`.

## Publishing it

A published package is a git repository with the package's file at its root, named after it
(`jot.rkt`), or `main.rkt`, or what the declaration's `#:main` names. It may `require` files
of its own (`(require "lib/x.rkt")`). Tag each release so users can pin it, and say in the
README what to put in `#:grants`: `jot` needs none, since it reads and edits only buffers.

A user then declares it:

```racket
(use-package jot
  #:source "github:you/jot"
  #:pin "v0.1"
  #:commands (jot-insert jot-tagged jot-clear jot-count)
  #:modes (jot-mode)
  #:custom (jot-prefix "* "))
```

edom fetches it at that tag into its package store, records the commit and content hash in
`packages.lock`, and asks the user to trust that content. Until the first use of one of
its commands or its mode, they are stubs; the first one loads the package and then runs.
`#:custom (jot-prefix "* ")` is `(setopt jot-prefix "* ")`. The guides test does exactly this
with a local repository.

What a fetched package may do:

- It runs under the runtime's guard: it reads and writes files only in its own directory,
  reaches no network and runs no program, unless it declared the kind in `#:grants` and the
  user allowed it. A kind it did not declare is refused without a question.
- Its `setopt` of a setting that names a program (a `program` setting, such as
  `edom-helia-executable`) is refused: only the user says which programs edom runs.
- It may not use symbolic links, more than 10,000 files or 64 MB.
- `define-package`'s `#:depends` and `#:version` are read as text before any of the
  package runs, so they must be written out, not computed.

Next: [writing a native package](06-native-package.md).
