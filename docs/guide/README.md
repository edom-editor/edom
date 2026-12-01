# Guides

These pages are the tutorial path through edom: read them in order to go from building it to
writing packages for it. The reference pages they point to say everything; these say what to
do first.

1. [Getting started](01-getting-started.md): building edom, the first launch, the keys that
   matter with and without evil, and the help system.
2. [Configuring edom](02-configuring.md): `~/.edom`, settings, keys, hooks, modes, advice and
   `use-package`, with a whole configuration to start from.
3. [Coming from Emacs](03-from-emacs.md): an `init.el` translated, what is different and
   why, and how to run an Elisp library.
4. [Coming from Neovim](04-from-nvim.md): modal editing, the leader, language servers,
   terminals, and what takes the place of the usual plugins.
5. [Writing a package in Lisp](05-lisp-package.md): a small package walked through, tested
   and published for `use-package`.
6. [Writing a native package](06-native-package.md): a package in Rust over the package API,
   with a worked example.
7. [Trust and capabilities](07-trust.md): what code runs when, what it may do, and remote
   control.

The references:

| Page | What |
|---|---|
| [`lisp-api.md`](../reference/lisp-api.md) | The control Lisp: package, command, setting, variable, keys, hook, advice, mode |
| [`packages.md`](../reference/packages.md) | `use-package` and writing a native package |
| [`keys.md`](../reference/keys.md) | The keys a fresh edom binds, and where |
| [`remote-control.md`](../reference/remote-control.md) | The socket `edom-ctl` talks to |
| [`protocol.md`](../reference/protocol.md) | The contract between the Rust core and the Lisp runtime |
| [`architecture.md`](../architecture.md) | How the parts fit together |
| [`decisions.md`](../design/decisions.md) | Why things are as they are, one decision at a time |

## How the guides are checked

Every Lisp example in these pages is part of a file under `tests/integration/fixtures/guide/`
that `tests/integration/tests/guides.rs` loads into a running edom and checks: a block of
code here that is not in a fixture fails that test, and so does a fixture that stops doing
what the guide says. The Rust example of the native package guide is
`packages/api/tests/guide/`, built and tested by `packages/api/tests/guide.rs`. The tables of
keys (the ones with the columns Key, Where and Command) are checked against a fresh edom by
`core/tests/guide_keys.rs`. Shell commands and other editors' code (Emacs Lisp for GNU
Emacs, Lua for Neovim) are not checked.
