# edom 𐤀𐤃𐤌

emacs is a wonderful program, and it is wildly customizable. However,
I was continually frustrated that I could not get a modern web
browser running in emacs. Instead of fighting to hack one in, I
decided to instead experiment with replacing it altogether. 
This project is an experiment looking into how effective current LLMs
can be for willing my ideal software into existence.

edom (short for "editor DOM") is a software environment heavily
inspired by emacs but instead written in Rust. 𐤀𐤃𐤌 is edom in Phoenician letters.
It's essentially a clone of emacs with a WebKit browser hacked in. For me, this is ideal,
as I can now hop between both systems while using the same keybinds.
Anecdotally, it has already become my default editor and default browser.

Contributions, and critiques of the design and the interfaces, are welcome. I am unlikely
to be a very active maintainer, though. Above all else, I am aiming to
be a user of edom more than its steward.

Proceed with caution. Everything beyond this point was not written by a human.

## What it is

edom works as Emacs does. Everything is a buffer, every key runs a named command, and a
Lisp can change all of it. Web pages and terminals are buffers too, under the same keys:
evil's by default, or Emacs's (`M-x evil-mode`).

Here the output of a command goes into a form on a web page. It is selected in a terminal
with `V`, yanked, and put in the page's text field through an edom buffer. The keys are
shown at the bottom right.

![Terminal output selected, yanked and written into a form on a web page](docs/images/demo/form.gif)

The terminals are powered by libghostty, the terminal engine of
[Ghostty](https://ghostty.org). It reads what programs write and keeps the terminal's
state. edom draws the terminal itself, on the GPU, and keeps the programs in a daemon of its
own, so they go on when edom quits.

Underneath it is not Emacs. A Rust core owns the text, the keys, undo and drawing. Lisp runs
in a separate Racket process, and a command that takes more than 4 ms goes on in the
background while you type. A web page's headings, links and fields are mirrored into the same
tree of nodes as your text, where Lisp can read them.

`C-h k` says what a key does and where that is defined, in a page, a terminal or a git
status:

![C-h k on a key of a web page, of a terminal and of magit](docs/images/demo/help.gif)

The matches of a search can be edited as text and written back to their files:

![Search results edited and written back to their files](docs/images/demo/search.gif)

[edom-review](https://github.com/edom-editor/edom-review) is for reading what an agent
changed. The agent suggests an order, you comment in the code, and after it answers, the
code that changed comes back first. In this clip a script plays the agent.

![An agent's change reviewed, commented on and read again](docs/images/demo/review.gif)

[The tour](docs/tour.md) has the other clips and a list of what works: git and jj, language
servers, Agda, LaTeX, notes, themes, commands in Lisp.

## Limits

- It runs on macOS on Apple Silicon only, and needs 15.4 for everything to work.
- There are no releases. You build it with Nix, and the app runs programs from your Nix
  store, so it does not work on another Mac.
- It is early, and grew around what its author uses. Interfaces change without notice.
- It is not GNU Emacs, and your `init.el` will not run. You configure it in a Lisp hosted by
  Racket that uses Emacs's names. Its own Emacs Lisp runs libraries such as s.el and dash.el
  unmodified, and not yet packages that need Emacs's display, windows or processes. Magit,
  evil and the others are written again for edom, each with part of the original.
- Only some code is confined. Lisp packages that edom fetches run in a macOS sandbox with the
  powers they declare. Native packages in Rust are part of the app and can do whatever it
  can. Your init file, and an Elisp library you approve, run with your rights.
  [SECURITY.md](SECURITY.md) and the [threat model](docs/threat-model.md) say what is
  defended and what is not.
- It sometimes misses its speed goal, which is 99 keys in 100 drawn within 8 ms, counted to
  the end of the GPU's work, with Lisp running. In the last full run (2026-11-26, a busy M1
  Pro) 14 of 15 cases met it, and one took 9.1 ms.
  [The measurements](docs/design/measurements.md) have the rest.

## Install

You need [Nix](https://nixos.org/download) with flakes enabled and about 9 GB for the build.
The first one takes tens of minutes.

```sh
git clone https://github.com/edom-editor/edom
cd edom
nix develop          # Rust, Racket, just and the rest, from the flake
just fetch-elisp     # dash.el and s.el (GPL) into third_party/, which git ignores
just app             # fetches the packages, builds and signs target/edom.app
open target/edom.app
```

Press `SPC` and wait to see what can follow. `M-x` runs a command by its name, `C-h m` lists
the keys of the buffer you are in, and `C-g` gets you out of a prompt.

Most features are packages in [repositories of their own](https://github.com/edom-editor),
which [dist](https://github.com/edom-editor/dist) puts together and `just app` fetches.
`EDOM_DIST=none just app` leaves them out.

## Read on

- [Getting started](docs/guide/01-getting-started.md), also when a build or a start goes
  wrong, and [configuring](docs/guide/02-configuring.md), with a whole configuration to copy.
- Coming from [Emacs](docs/guide/03-from-emacs.md) or [Neovim](docs/guide/04-from-nvim.md).
- Writing a package [in Lisp](docs/guide/05-lisp-package.md) or
  [in Rust](docs/guide/06-native-package.md), and [trust](docs/guide/07-trust.md).
- [Reference](docs/reference/): the Lisp, the default keys, packages, the protocol.
- [Questions](docs/faq.md), with a comparison to other editors, and the
  [roadmap](ROADMAP.md).
- [Architecture](docs/architecture.md), and the [decisions](docs/design/decisions/index.md)
  behind it.
- [Contributing](CONTRIBUTING.md). AI coding agents write almost all of edom, under its
  author's direction.

## Licence

BSD Zero Clause (`0BSD`): [LICENSE](LICENSE). dash.el and s.el are GPL. They are fetched and
never committed. [NOTICE](NOTICE) names what else edom is built from.
