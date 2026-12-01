# An iOS companion: a WebKit browser that shares edom's bookmarks and history

Status: a design to return to; nothing here is built. Written 2026-11-21.

## Why not edom itself on iOS

A port of edom to iOS is a port of its platform layer, not a recompile. iOS forbids what edom
rests on:

- **Child processes.** iOS apps cannot start programs. edom runs its Lisp runtime as a child
  process, starts shells for terminals, and runs git, jj, ripgrep, language servers, direnv
  and others for its packages.
- **Code generated at run time.** Racket CS compiles to machine code as it runs; iOS forbids
  that outside Apple's own processes. The Lisp would run interpreted (Racket's portable
  bytecode, or another runtime), slowly for big packages.
- **AppKit.** The shell and the macOS glue (`webview/src/mac.rs`: windows, web views,
  Keychain, pasteboard, PDFKit, share sheets) are AppKit; iOS needs UIKit equivalents.
- **Files and distribution.** An app sees its own container and files the user picks; the
  App Store refuses apps that download code that changes what they do (`use-package`).

A native iPad edom with terminals over ssh, Lisp interpreted in process and tools replaced by
libraries or a server is months of work. A companion is weeks, and covers what is wanted on
the phone: browsing with the same bookmarks and history, and a few actions on the Mac's edom.

## What the companion is

A small iOS and iPadOS browser, in Swift over WKWebView (every iOS browser uses WebKit outside
the EU), in its own project. It is not edom: no Lisp, no buffers, no terminals.

- **Pages** in tabs, with the system's AutoFill for passwords (password managers fill web
  views through iOS's AutoFill; no extensions needed), Reader, and a content blocker built
  from the same rule lists edom compiles (WebKit's content rule lists exist on iOS).
- **Keys on an iPad with a keyboard**, Vimium's way, as edom's pages do: `f` hints, `j`/`k`
  scroll, `H`/`L` history, `o`/`O` open, `/` find, `ESC` to leave a field. The hints reuse
  edom's page script (`core/src/web/edom.js`, 0BSD). iOS keeps some Command shortcuts for
  itself; keys are taken through `UIKeyCommand` and `pressesBegan`.
- **Touch on a phone**: ordinary browser gestures; the keys are an extra, not the design.

## Sync

The sync hub is the WebDAV server edom's bookmarks already use with floccus (BM-0001's sync,
decisions/bookmarks.md). No new server.

- **Bookmarks** stay one XBEL file on the hub, the format floccus reads and writes, with
  floccus's merge rules (a change on either side since the last sync wins; a deletion on one
  side and an edit on the other keeps the edit). The companion, floccus and edom agree on one
  file, so any of them can be the only one running.
- **History** is new. Each device appends to its own file on the hub,
  `history/<device-id>.jsonl`, one JSON object a line: `{"url", "title", "time" (seconds since
  the epoch, UTC), "device"}`. A device never rewrites another's file; it reads the others'
  files from the byte offset it last read (kept locally) and merges them into its own history,
  ordered by time, with the same URL and time taken once. A device compacts only its own file
  (keeping the last N months). Deleting history on one device writes a tombstone line
  (`{"forget": url-or-prefix, "time"}`) the others honour. Private browsing writes nothing.
- **edom's side** (to build first, useful on its own): `browse-history` merges the other
  devices' files into its history and appends its own visits, on a thread, through the
  broker's network access to the hub; the URL and credentials are the same settings and
  Keychain item the bookmark sync uses.
- **Encryption**: the hub is on the owner's tailnet; floccus can encrypt the XBEL with a
  passphrase. History lines can be encrypted the same way (one key, kept in each device's
  keychain), decided when it is built.

## Actions on the Mac's edom

Through `edom-ctl` (remote control API 4, `docs/reference/remote-control.md`), reached over
ssh on the tailnet, so the phone needs no new protocol:

- **Now, with no code:** the iOS Shortcuts app's "Run Script over SSH" action runs
  `edom-ctl open /path[:line]` on the Mac. It works with `(setopt remote-control-methods
  '(open))`.
- **A narrow `browse` method** (to add to remote control, allowed by its own entry in
  `remote-control-methods`): opens a URL in edom's browser and brings edom forward. A share
  sheet shortcut "send this page to my Mac" is then one line, and the companion can offer the
  same as a button.
- **Further narrow methods** as wanted, each a separate entry the owner allows: "save this
  page as a note", "run command NAME". Never `eval`, never reads.

## Distribution

For the owner's own use: a paid developer account (TestFlight builds, no review), or free
signing that expires every seven days. An App Store release would need the usual review; the
companion downloads no code, so nothing in it conflicts with the rules.

## Order of work

1. The Shortcuts script for `edom-ctl open`, and floccus on iOS for bookmarks (no code).
2. In edom: the `browse` method, and history sync to and from the hub.
3. The companion: tabs, the hints and keys, bookmark and history sync, the content blocker.
