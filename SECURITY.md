# Security

edom is a personal project, developed by one person for their own use. There are no
releases, supported versions or security updates: whatever is on the main branch is all
there is, and running it is at your own risk.

## Reporting a vulnerability

Please report it privately, through GitHub's private vulnerability reporting: the
**Security** tab of the repository, then **Report a vulnerability**. Do not open a public
issue. Say what you found, how to reproduce it, and what it lets an attacker do. Reports
are read and fixed as time allows; there is no bounty and no fixed response time.

## Threat model in short

edom runs code from several sources, and they are not alike:

- **Owner code** (your init files and edom's own Lisp) runs with your rights, unguarded.
- **Native packages** are compiled into edom and run with its full rights; the programs
  they start are held to their lists.
- **Guarded packages** (every Lisp or Elisp package that is not an init file) are held to
  what their manifest declares: files in their directory, no network, no programs, and
  through edom only the commands that edit the buffer, unless you grant more. A package
  `use-package` fetches, and a package that is a program in another language, runs in a
  process of its own (or a shared one, when it asks for no powers) under a deny-by-default
  Seatbelt profile. Elisp libraries you approve and `#:load-path` packages run in your own
  Racket process under an in-process, best-effort guard.
- **Remote control** (tools on the socket) is guarded like a package and asks you before
  anything beyond editing. By default it only acts (opens files, runs commands, types
  keys) and reads nothing back; reading edom is a setting you turn on.
- **Web pages** run in WebKit's sandboxed processes.
- **Trusted directories** are separate: a project's own code runs only in one you trusted.

Only a key you type grants anything. The full model is in
[docs/threat-model.md](docs/threat-model.md).

## In scope

- Anything a web page, a site, a network attacker, a malicious repository, terminal
  output, a fetched package or a remote-control client can do beyond what the model says.
- Another local user reaching your edom, its sockets or its files.
- Sealed files (the grants, trust, extension and web-data stores) being read or changed
  undetected, even by a process of your own user.

## Out of scope

- Other processes running as your user, except against the sealed files above: they can
  already do what you can.
- Root, the kernel, physical access, and bugs in the libraries edom builds on (report those
  upstream).

## Known limits

- **The in-process guard is best-effort.** Elisp libraries you approve and `#:load-path`
  packages share one Racket process, one module registry and one Elisp symbol table with
  your own Lisp. That guard is not a sandbox; trusting such a package gives it substantial
  power. Fetched packages are confined by Seatbelt, a sandbox with its own limits (see the
  threat model).
- **Native packages are fully trusted**: they are compiled in.
- **Other people's files are parsed in edom's process.** Every PDF (a local file as well
  as one a page opens) by PDFKit, outside WebKit's sandbox; source files by tree-sitter's
  parsers (C code generated per language); and whatever a terminal's program prints (a file
  `cat`ed from a cloned repository, a remote shell) by libghostty-vt. A parsing bug in any of
  them is one in edom. libghostty-vt is built with Zig's safety checks on (`ReleaseSafe`), so
  that hostile output reaching a bounds, overflow or unreachable error stops edom instead of
  corrupting its memory.
- **Trusting a directory trusts what is below it.** One `yes`, whatever feature asked,
  lets every feature that runs a project's code (language servers, LaTeX builds, Agda,
  helia, git and jj, direnv, `:!`) run the code of that directory and the projects in it.
  A project put below it after you trusted it (a clone, an unpacked archive) is asked about
  on its own, by when its directory was made: a tool that sets that time back (an archive
  restored with its creation times) can make it look older and covered. A directory deleted
  and made again at a trusted path is trusted with it: untrust it first.
- **A process grant is a code-execution grant.** Letting a package run `git`, `sh`, `curl`,
  `ssh`, `env`, an interpreter or a build tool lets it run anything as you.
- **Init files are fully trusted**: they run with your rights and can run programs
  directly.
