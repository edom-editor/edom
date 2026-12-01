# Threat model

What edom protects, from whom, where the lines are and where they are not. It is a
personal project run by one person on one Mac; the model is that user's. The decisions it
cites are in [`design/decisions/security.md`](design/decisions/security.md) (`SEC-` numbers).

## Assets

- **The user's account**: files, programs it can run, its other applications. Code that
  runs as the user can do all of this; most of the model is about what does not.
- **Web sessions**: cookies and site data of the default profile (sealed at rest with a key
  in the Keychain, SEC-0062 to SEC-0065, SEC-0080), and what logged-in pages show.
- **Secrets typed into edom**: passwords read with `read-passwd` (shown as bullets, kept in
  no history, never seen by remote control).
- **Integrity of edom's own state**: the grants, trust and extension files (sealed so that
  a change made outside edom is not taken, SEC-0066), the init files (checked at start,
  SEC-0072), the undo log.

## Principals

Every actor is a principal, and acts only through what it was granted:

| Principal | Runs as | May, by default |
|---|---|---|
| The user at the keyboard | the user | everything; only a key the user types answers a question that grants something |
| **Owner code**: the init files (`~/.edom`) and edom's own Lisp | the user, unguarded, in the Lisp runtime | everything the user can do, including running programs directly |
| **Native packages** (compiled into edom: `lsp`, `vc`, `helia` ...) | edom's process, full rights | in practice anything edom can; by policy, the programs its manifest lists and its settings name (the choke point holds that) |
| **Guarded packages**: every Lisp or Elisp package that is not an init file (`use-package`, `elisp-package`, `--package`) | those `use-package` fetches and `--package` files: a second Lisp runtime confined by Seatbelt (no network, no programs, files only through the core's grants), with the in-process guard inside; `elisp-package` libraries and `#:load-path` packages: the owner's runtime under the in-process guard, in the control Lisp or elisp-lite only | files in its own directory, no network, no programs, unless granted; through edom only the native commands that edit the buffer, files where granted (SEC-0091) |
| The remote-control client (`edom-ctl`) | the Lisp runtime, guarded and confined, for its `eval`; the core, for its commands | open a file for the user to see, and run or type what is `pure`, a non-`external` Lisp command, or a native command that only edits, hearing back only whether it was done; asked before anything else; programs only with `processes`; query, `eval` and events only once the user turned reads on (SEC-0104) |
| A web page | WebKit's content process (sandboxed by WebKit) | its own origin; no edom script or message handler; no subresource or frame of this machine or the local network from a public page (top-level navigations there are not yet held, spec/web/browser-security#R21) |
| A project's code (`build.rs`, `.envrc`, a repository's git config) | whatever program runs it | nothing until the user trusts the directory |

**Trusted directories** are not a principal. They are a separate list: where a project's own
code may run when an owner's or a native package's program would run it (SEC-0001).

## Trust boundaries

1. **WebKit's sandbox** between pages and edom. Pages are mirrored into the tree as data;
   navigations are asked about; non-web schemes are refused.
2. **The core and the Lisp runtime**, a separate process speaking a versioned protocol.
   Every edit the runtime makes is a transaction held to the effect class of the command
   that made it; processes, grants and trust are the core's.
3. **The sandbox of guarded packages** (SEC-0150): a second Racket process under a
   deny-by-default Seatbelt profile for the packages `use-package` fetches; what it reaches
   of files and programs it asks the core for, under grants. Its end never ends the
   owner's runtime.
4. **The guard inside the runtime**, between the user's Lisp and a guarded package's in
   the owner's runtime, and between the packages sharing the sandbox (see below: this one
   is the weakest).
5. **The trusted-directory list**, between edom and a project's code.
6. **The user's uid**, between edom and other users. Other local users are kept out by
   file modes, per-user temporary directories and peer checks on every socket.

## Defences

- **Processes** go through one choke point in the core, which checks the principal's grant
  and whether the program runs code from an untrusted directory (SEC-0001, SEC-0069).
- **Grants and trust** are asked in the minibuffer, by questions only a typed key answers;
  Lisp cannot edit or accept them, a remote client is told `busy`, and keys typed as the
  question appears are ignored (SEC-0086).
- **Guarded Lisp packages** run under a Racket security guard and a weaker code inspector,
  on threads of their own, with a plumber of their own and an environment without its
  secrets; what they raise or leave behind runs as them, not as the user (SEC-0070,
  SEC-0081 to SEC-0084, SEC-0089, SEC-0090). In Elisp, what they could change of the
  owner's code (macros, interactive forms, properties, the load path, the features) is
  copied, owned or refused, files in their directories load as them, and their macros
  expand into their own code (SEC-0092). Fetched packages run only after the user
  trusted their exact content, checked file by file as they load; what their manifests
  name is fetched only after the user said so (SEC-0095).
- **Native commands** are checked for the principal they run for, at every depth: a guarded
  package, its hook's or timer's function and remote control run only the commands that
  edit the buffer, files only where granted, programs only with a process grant (held at
  the choke point whichever feature starts them), and accept only prompts they opened
  (SEC-0091). A secret being typed is read by nobody (SEC-0093).
- **Remote control** needs a token readable only by the user, and never runs a command
  that evaluates code with the user's rights (SEC-0088); its own `eval` runs guarded. By
  default it reads nothing: queries, `eval` and events are refused, and what it runs
  answers only whether it was done, so an agent can act and show the user a file without
  reading what is open in edom (SEC-0104).
- **The terminal daemon** answers only clients that show its token (SEC-0083).
- **The Lisp runtime** starts with the user's Racket environment ignored (SEC-0085).
- **Downloads** are quarantined for Gatekeeper and their names lose characters that
  disguise a file's type (SEC-0087).
- **The web**: HTTPS first, failing closed; public pages cannot reach local hosts, through
  a redirect neither (SEC-0096); links say where they go; clipboard and paste hygiene
  (SEC-0050 to SEC-0057); a page's questions are bounded and a hidden page asks none
  (SEC-0100); titles and names a page or a program chooses are cleaned (SEC-0101).

## In scope

Pages and sites; a network attacker; a malicious repository opened in edom; malicious
terminal output; a fetched Lisp or Elisp package that turns out hostile; a remote-control
client acting beyond what the user allowed; another local user.

## Out of scope

- **Another process running as the same user.** It can read and write what the user can,
  and so change edom's Lisp, the init files, or the shell's startup files. edom narrows
  this only where it can: secrets and its own state files are sealed or checked, so such a
  process cannot read the sealed web data at rest or have a changed grants file taken.
- Root, a compromised kernel or hardware, physical access to an unlocked machine.
- Bugs in WebKit, Racket, PDFKit, tree-sitter, libghostty-vt and the other libraries edom
  builds on, beyond keeping them current and building them with their checks on: the ones
  that parse other people's content in edom's process are a known limit (below), and
  libghostty-vt is built `ReleaseSafe`, with Zig's bounds, overflow and unreachable checks,
  because turning them off would be edom's choice, not the library's
  (spec/platform/terminals.md#R176).

## Known limits

- **The Lisp guard is best-effort and in-process.** The Elisp libraries the init files
  load and `#:load-path` packages share one Racket process, one module registry and one
  Elisp obarray with the user's own Lisp, held by Racket's security guard and inspector
  alone, and so written in the control Lisp or elisp-lite only (no Racket code, which could
  start a place outside the guard). Fetched packages run in the sandbox, where an escape of
  the guard reaches what the sandbox reaches: no network, no programs, the files the core
  serves under each package's grants, and the other fetched packages sharing it (one
  sandbox for all, measured against one each in docs/design/measurements.md). Trusting a
  package gives it substantial power: treat it as running code you have read.
- **A process grant is a code-execution grant.** Allowing a package to run `git`, `sh`,
  `curl`, `ssh`, `env`, an interpreter or a build tool lets it run arbitrary code as the
  user, through that program's arguments, configuration or input.
- **Init files are fully trusted.** They run with the user's rights, unguarded, and can
  run programs directly.
- **Native packages are fully trusted.** They are compiled into edom and run with its
  rights; the choke point holds the programs they start, not what else their code does.
- **Shared Elisp data.** Lists the owner's Lisp keeps in shared variables (hooks, keymaps,
  alists) can be changed by guarded Elisp with `setcar`, and a `(lambda ...)` list left in
  one is compiled as whoever calls it (SEC-0084, SEC-0092).
- **Other people's files are parsed in edom's process.** Every PDF, a local file as much
  as one of the web, by PDFKit, not in WebKit's sandbox; every source file by tree-sitter's
  generated C parsers and hand-written C scanners, with no size bound or deadline
  (spec/engine/syntax.md); and every byte a terminal's program prints, and every snapshot
  a host's daemon sends, by libghostty-vt (built with its safety checks on, so a bug that
  hostile output reaches stops edom rather than corrupting it). A parsing bug in any of
  them is one in edom. Moving PDFs to a sandboxed helper is designed, not built
  (SEC-0099); the others have no plan yet (spec/security/principals.md#R46).
- **Trusting a directory covers what is below it.** Trust is per directory, not per
  feature: one `yes` to any question lets every feature that runs a project's code run it
  there, and the question says so (spec/security/grants-trust.md#R62). A project made below
  a trusted directory after it was trusted is asked about on its own, judged by its
  directory's birth time (R64); a tool that restores old creation times can make one look
  older, and a directory deleted and made again at a trusted path is trusted with it
  (R50).
- **Remote control with `external` or `processes` granted** is close to the user's own
  authority.
- **The browser** (`spec/web/browser-security.md`, review of 2026-11-22). Until its rules
  are built: a PDF a page navigates to is parsed in edom's process with no key pressed
  (R22); a public page can send top-level `GET`s and form `POST`s to the home network and
  edom's own servers (R21); HTTPS first re-sends a page's `http:` navigation as edom's own
  load, with `SameSite=Strict` cookies (R19); every page of `default` is readable by
  guarded packages through the mirror (R29); a page's question opens in the shared
  minibuffer while the owner types in another window (R17); hint labels live in the page's
  document (R8). Safe Browsing and Intelligent Tracking Prevention are switched on or left
  to WebKit but not verified for an application's views (R3, R25).
- **Remote control with reads off still learns from outcomes**: whether a command it runs
  succeeds can depend on the text (a search). `remote-control-methods` set to `'(open)`
  leaves it nothing to probe with (SEC-0104).
- **Data in shared Lisp state** (an Elisp variable a package sets, a hook list) is read by
  whoever reads it; a lambda written as a list there is compiled as the caller (SEC-0084).
