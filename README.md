# edom 𐤀𐤃𐤌

emacs is a wonderful program, and it is wildly customizable. However,
I was continually frustrated that I could not get a modern web
browser running in emacs. Instead of fighting to hack one in, I
decided to instead experiment with replacing it altogether. 
This project is an experiment looking into how effective current LLMs
can be for willing my ideal software into existence.

edom (short for "editor DOM") is a software enviroment heavily
inspired by emacs but instead written in Rust. 𐤀𐤃𐤌 is edom in Phoenician letters.
It's essentially a clone of emacs with a WebKit browser hacked in. For me, this is ideal,
as I can now hop between both systems while using the same keybinds.
Anecdotally, it has already become my default editor and default browser.

Contributions, and critiques of the design and the interfaces, are welcome. I am unlikely
to be a very active maintainer, though. Above all else, I am aiming to
be a user of edom more than its steward.

## What it is

edom keeps Emacs's model: everything is a buffer, every key runs a named command you can
ask about, and a Lisp can change all of it. Underneath, it differs from Emacs in three ways.

- **Lisp never holds up input.** A Rust core reads keys, edits text and draws on the GPU.
  Lisp runs in a separate Racket process, and each command it runs has a time budget
  (4 ms). A command that overruns goes on in the background while keys keep working.
- **Content is a tree, not flat text.** A buffer is a node of a document tree, and a web
  page shown by the system's web view (WKWebView) is mirrored into the same tree as
  elements: headings, links, paragraphs, form fields.
- **Code acts under explicit authority.** Every command declares an effect class (`pure`,
  `local`, `reversible`, `external`). A package declares the powers it needs (programs,
  files, the network), runs only after you trust its content, and is held to what it
  declared; see [the catch](#the-catch) for how far that goes.

Here is what the tree buys today. This command, from edom's default Lisp
(`lisp/init/page-commands.rkt`), moves to the next heading of a web page:

```racket
(define (page-headings)
  (filter element-start (elements-by-role "heading")))

(define-command page-next-heading
  #:effect external
  "Move to the next heading of the page after the cursor. On a live web page the page scrolls to it."
  (let ([next (first-heading-after (page-headings) (point))])
    (if next
        (go-to-heading next)
        (error "No heading after this place"))))

(keymap-set page-normal "] ]" page-next-heading)
```

`C-h k ] ]` on the page names the command, its effect class and the file and line that
bound it, as for any key in any buffer.

## What works today

- **Editing**: evil's modal editing (states, operators, counts, text objects, `.`, marks,
  ex commands, surround, commentary, align), or Emacs's keys (`M-x evil-mode`); an undo tree
  saved with each file; which-key; Emacs's help (`C-h k`, `C-h f`, `C-h v`, `C-h m`) with
  the file and line of every definition.
- **Finding things**: a minibuffer with completion in the style of vertico, orderless and
  marginalia; project files, ripgrep search with live results, lines, definitions, recent
  files; embark-like actions and exports.
- **Terminals** on [libghostty](https://ghostty.org)'s terminal state, drawn by edom.
  Programs run in a small daemon, so they survive quitting edom; terminals on other
  machines through ssh.
- **Web pages** in the system web view (WKWebView), with edom's keys first, link hints, a
