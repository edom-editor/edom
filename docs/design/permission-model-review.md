# Permission model review (2026-11-25)

A from-scratch review of how edom decides who is asking and what they may do, written after
the tenth hardening pass. It reads the model as built (specs and code at commit `9537e3d1`),
names where it is ambient authority, compares it with established designs, lays out four
options and recommends one, with a migration plan, invariants and a test matrix.

Citations are `file:line` at that commit. "D" and "R" numbers are those of the spec file
named; "SEC-" numbers are `docs/design/decisions/security.md`.

## 0. Summary for the owner

**What is wrong.** edom decides what a request may do by working out, at the moment it
arrives, *who sent it*: from a name the Lisp runtime writes on the request, from a "who is
acting now" field the core keeps, from whether remote control is "being served" right now,
and from lists of command names. "Nobody in particular" was the owner until two weeks ago
and is still the owner in several places. Every new way for work to reach the core (a hook,
a timer, a macro, `.`, a preview, a parked prompt, a lazy call, a mode body) has to remember
to carry that answer across, and each pass found the ones that forgot. The worst part is
that the name on a request is written by a process that also runs the code being guarded:
the owner's Lisp runtime hosts other people's Elisp in the same memory, and the sandbox hosts
every fetched package together, so the "who" is only as good as Racket's in-process guard,
which the threat model itself calls best-effort. The patches of rounds 9 and 10 are right,
but they are patches to this design: the number of places that must get "who" right grows
with every feature, and tests cover a few dozen of roughly two thousand combinations.

**What I recommend.** Stop working out *who* from context, and make it a fact of the
connection or the object. In four steps, each shippable on its own: (1) the owner's Lisp
runtime holds only the owner's code, so everything it sends is the owner's, with no names to
check; libraries your own Elisp calls directly (dash, s) become your code once you approve
their exact content, and every other package runs in a sandbox; (2) a sandboxed package that
holds any power (programs, files, network) gets a runtime of its own, so its identity is the
socket it speaks on, not a name it writes; (3) inside the core, "who is acting" becomes a
required value carried with every request and every piece of deferred work, so forgetting
it does not compile, and "nobody" is never the owner; (4) the valuable things (files,
programs, pages, your commands and settings) are reached through handles the core hands out,
and a file a package asks you to pick in a prompt is granted by your picking it. Ordinary
editing stays as it is: a package's command may edit the buffer it runs in.

**What you would notice day to day.** Almost nothing today: your configuration in
`~/dotfiles/edom` loads no other people's Lisp (helia, agda and remote-control are edom's
own native packages) and remote control is limited to `open`, so steps 1 to 3 change no key,
no setting and no command you use. Later, when you install a fetched package that runs
programs (a magit in Elisp, say), it would start in its own process (about 140 MiB and a
third of a second, once, in the background). A package that wants a file would more often
ask you to pick it than to grant it a whole directory.

**Decisions that are yours** (my recommendation in each):

1. *Elisp libraries your own Elisp calls directly.* When your init calls `(-map ...)` from
   dash, should dash run as you, once you have approved that exact version, or stay
   "guarded" in your Lisp's memory? Example: you approve dash 2.19.1; from then on it runs
   with your rights, like your own code; a new version asks again. **Recommend: run as you,
   approved by content.** The guard there is weak anyway (a library can change your hook
   lists with `setcar`), and pretending otherwise is what produced several holes.
2. *A process per package that has powers.* Is about 140 MiB per such package acceptable?
   Example: a git porcelain with the `git` grant runs alone; ten packages that only edit
   text share one process. **Recommend: yes**, with a setting to cap the count.
3. *Picking a file in a prompt grants that file.* When a package opens a file prompt and you
   choose `~/notes/x.md`, should that one file be the package's to read and write for this
   command, with no further question? Example: a formatter package asks "File to format:"
   and you pick a file; it can then touch that file only. **Recommend: yes**; directory
   grants stay for packages that need a tree.
4. *Remote control's `eval`.* Your config allows only `open`. Should `eval` move to a
   runtime of its own (or be dropped until you want it) instead of running inside your Lisp
   under the guard? **Recommend: move it out**, and keep it off by default.
5. *What a program grant says.* Allowing a package to run `git` lets it run any code as you
   (through `git -c core.pager=...`). Should the question say exactly that? Example:
   "magit wants to run git, which can run any program as you. Allow?" **Recommend: yes**,
   and offer narrower grants later (a fixed subcommand list) where a package declares them.

## 1. The model as built

### 1.1 Principals

There is no type for "a principal". There are three unrelated representations:

- `Option<String>` in the core: `Editor::acting_principal()` (`core/src/principal.rs:402`),
  `None` meaning the owner. The strings are package names, `"remote-control"`
  (`core/src/remote_control.rs` `REMOTE_CONTROL`) and `"(unknown)"`
  (`core/src/grants.rs` `UNKNOWN_PACKAGE`).
- `process::Principal::{Core(&'static str), Lisp { package, command }}` at the process choke
  point (`core/src/process.rs:294-305`).
- `NetPrincipal::{Owner, Core, CoreHosts, CoreOrigin, Subresource}` for the network
  (`core/src/net.rs:148-170`).

None is derived from another. The principals, and how each is recognised:

| Principal | Recognised by | Runs where | Default rights |
|---|---|---|---|
| Owner at the keyboard | `acting == None` and `!serving`, plus `owner_key` around key dispatch (`core/src/editor.rs:503`, `:2858-2862`, `:3388`) | core | everything |
| Owner code (init files, edom's Lisp) | the runtime names an init-file package (`is_owner_package`, `core/src/principal.rs:385`) | owner runtime, unguarded | everything, including `subprocess` directly |
| Native packages | `Principal::Core(NAME)` the package passes itself (`packages/api/src/ed/process.rs:14-21`); build-time lints (packages/api.md R7, R8, R34) | edom's process | everything; `Ed::broker()` is the whole broker (`packages/api/src/ed/capability.rs:17-19`) |
| Guarded Lisp/Elisp package, in the owner runtime (`elisp-package`, `#:load-path`) | the `package` the owner runtime writes on a request; `current-package` is `protect-out` (`lisp/runtime/package.rkt:42`, `:84`) | owner runtime, Racket guard + inspector, thread per call | edits-only native commands, own files, nothing else unless granted |
| Guarded package, in the sandbox (store packages, `--package`) | the `package` the sandbox writes, accepted if the sandbox holds that name (`lisp-host/src/host.rs:557-588`, `:3529-3535`) | one shared Seatbelt runtime (`lisp-host/sandbox/runtime.sb`) | as above; files brokered; no network at all (broker D26) |
| Remote control | `remote_control.serving` while a socket request runs (`core/src/remote_control.rs:1279`, `:2692-2703`); `eval` is `by_function` (`lisp-host/src/host.rs:819`) | core; `eval` in the owner runtime, confined | `pure`, non-`external` Lisp, edits-only native; more with `remote-control-grants` or a per-request yes |
| Web page | its view id and profile (`webview/src/mac.rs:940-946`); host for the `page` grant from `page.url`, which the script's `Meta` message sets (`core/src/web.rs:1859-1866`, `core/src/web/reading.rs:139-141`) | WebKit content process | its mirror, focus, hints; questions asked by origin (`core/src/web/ask.rs`) |
| Terminal program | no principal; shells run as `Principal::Core("terminal")` (`core/src/process.rs:691-695`); the edit server opens files with no principal, held (`core/src/edit_server.rs:672-765`) | its own process | as the user; edom takes titles, OSC 7, OSC 8 as data |
| Remote host (ssh) | no principal on the agent's wire (`terminal/src/ptyd/agent.rs`); remote vs. local from path text (`core/src/remote/exec.rs:63-66`) | the host | data only; trust and grants are per host identity (`core/src/trust.rs:113-157`) |
| `(unknown)` | what `principal_of` returns when nothing proves a principal (`lisp-host/src/host.rs:585`) | either runtime | a guarded package's ungranted share, never asked about (principals R63) |

### 1.2 How a request gets its principal

Every Lisp request is decided by `LispHost::principal_of` (`lisp-host/src/host.rs:557-588`)
and `chain_of` (`:593-614`):

1. a package the runtime names that is not an owner package acts as itself;
2. else, in the owner runtime, the first principal of the `chain` notification that
   preceded this request id (`serve`, `:2008-2029`);
3. else a live, non-`by_function` invoke's principal (the sandbox's floor is `(unknown)`,
   `:452-457`);
4. else an owner package named in the owner runtime is the owner; anything else `(unknown)`.

The result is then made ambient: `Editor::with_chain(principal, chain, f)`
(`core/src/principal.rs:449`) sets `acting`, `acting_chain` and the broker's `on_behalf` and
`chain` for the duration of `f`. `with_principal(None, f)` changes nothing (`:426-431`), so
"the owner" inside it means "whoever was acting already".

Paths, and where each takes its principal from (C = carried with the work item, A = read
from ambient editor state at the time it runs):

| Path | Source | Notes |
|---|---|---|
| Key from the front end | A: `acting`, `serving` | No key source recorded; grants-trust R48 asks for one, not built. `refuse_unless_owner` infers it (`core/src/minibuffer.rs:119-131`) |
| Lisp `ops`, `query`, prompt, `run-command`, `file`, process requests | C (package, invoke) + side-channel `chain` | `principal_of` |
| Invoke of a Lisp command | C: `Live::principal`, `Live::chain` | set from `deferred_principal()` or the command's package (`lisp-host/src/host.rs:807-831`) |
| Hook run | none: `Live::hook_run` has `principal: None`, `by_function` (`lisp-host/src/host.rs:104-127`) | each function's requests say whose they are |
| Timer | C at start (`core/src/timers.rs:337`, `:375`); when due, a hook call with no principal (`:303`) | runtime's `current-chain` captured (`lisp/runtime/client.rkt:1219-1228`) |
| Process callback | runtime chain captured (`client.rkt:1328-1330`); host records starter (`host.rs:3026`) | |
| Thread | Racket parameter inheritance of `current-package`, `current-chain` | anything stored in a plain variable escapes it |
| Prompt and its action | C: `opened_by` (`core/src/minibuffer.rs:884`); action `with_principal(opener)` (`core/src/editor.rs:2124`) | |
| Preview | check as opener (`core/src/principal.rs:626`); the visit itself, its mode and hooks, A | |
| Keyboard macro | A at record (`core/src/kmacro.rs:658-664`); playback is the owner's keys through `key_once` | macros are owner-only commands |
| `.` repeat | A; tainted when another principal typed (`core/src/evil/mod.rs:1131-1136`); separate gate `evil_dot_may_run` (`core/src/evil/repeat.rs:593-615`) | |
| Lazy call | C (`core/src/package/use_package.rs:1042`, run at `:2496-2510`) | `#:hook` pairs carry `None` (`:2542`) |
| Keymap wait replay | C principal; owner's keys replayed with `acting` None and `running_deferred` (`lisp-host/src/session.rs:1106-1111`) | `refuse_unless_owner` does not look at `running_deferred` |
| Mode body | C, captured at mode change (`core/src/major_mode.rs:571`, `:701`); run under `set_acting_principal` (`lisp-host/src/session.rs:929-939`) | `open` visits outside `serving`, so captures `None` |
| helia's rerun after trust | A (`packages/helia/src/lib.rs:1004-1022`) | queued only for the owner's run (`:941-945`) |
| Auto-revert | A (`core/src/auto_revert.rs:777`): `None` during a pump | owner's feature, benign |
| Remote control `run`, `keys` | A: `serving`, `taking`, `feeding`, `approved` (`core/src/remote_control.rs:1285-1290`, `:2711-2724`) | `after_command` runs after `serving` is cleared (`lisp-host/src/session.rs:1143-1144`) |
| Remote control `query` | C: explicit `principal_may_read_buffer(REMOTE_CONTROL, ..)` (`core/src/remote_control.rs:2958`) | |
| Page message | view id; no principal; the mirror is the page's | |
| Edit server (terminal programs) | none; opened held (`core/src/edit_server.rs:692-693`); forwarded launches under `remote_control.forwarding` (`:637-646`) | |
| Brokered `file` (sandbox) | `principal_of`; checked again on the worker (`lisp-host/src/host.rs:3337-3375`) | `FileAccess::check` itself takes no principal (`core/src/fs.rs:461-474`) |
| Remote connect may ask ssh's questions | A: `owner_key_effect()` (`core/src/editor.rs:3383-3396`) | |

### 1.3 Grants, effect classes, trust, owner-only

- **Grants** (`core/src/grants.rs:76-92`, `Grant` at `:133`): triples (package name, kind,
  target string). Kinds: `process` (program name, matched before `PATH` lookup), `net`
  (host), `file` (directory prefix of the resolved path), `code` (`sha256:` of a package's
  content), `command` (a command name), `page` (a site's host). Lifetimes: once, always
  (sealed file), declined (until quit), blanket (remote control only). Asked only in
  owner-only prompts after a typing delay (grants-trust R10, R11, R27, R46, R47).
- **Where they are checked.** The core: native commands for every link of the acting chain
  (`principal_may_run`, `core/src/principal.rs:638`; `may_run_native_now`,
  `core/src/editor.rs:2133-2158`), owner Lisp commands (`principal_may_run_lisp`,
  `core/src/principal.rs:708`; `core/src/editor.rs:1696-1711`), programs at the choke point
  (`core/src/process.rs:566-647`), page reads (`core/src/web/reading.rs:67-162`), brokered
  files (`lisp-host/src/host.rs:3337`). The Racket guard: files and network of the one
  package whose code runs (`lisp/runtime/package.rkt:278-326`), from grants the host copies
  to it (`send_grants`, `lisp-host/src/host.rs:646-663`). Seatbelt: what the sandbox process
  may touch at all (`lisp-host/sandbox/runtime.sb`).
- **Effect classes** (`pure < local < reversible < external`, `protocol/src/message.rs:57-73`)
  are declared by the command's author. They bound a Lisp command's batches
  (`core/src/batch.rs:205-243`), its `run-command` callees (`core/src/editor.rs:2005-2026`),
  nested native `external` commands (`:2142-2155`), macros and `.` (`:1681-1695`), and remote
  control's defaults. They do not bound a guarded principal: `principal_may_run` and grants
  do. Outside a Lisp invoke the owner's keys have no class at all.
- **Trusted directories** (`core/src/trust.rs`): a separate list, consulted at the choke
  point for programs a feature marks `runs_code_from` (`core/src/process.rs:612-621`).
- **Owner-only commands**: name lists (`core/src/principal.rs:250-300`: grants and trust,
  life, restore, clear, macros), plus `EDITS_ONLY` (`:41`, about 150 names) as the allow-list
  for everyone else, plus `mark_edits_only` for evil, plus evaluators by property
  (`command_evaluates`).

### 1.4 The decision flow

```
 front-end key ──► owner_key=true ─────────────────────────────┐
 socket line ────► serving=true (+approved, taking, feeding) ───┤
 page message ───► view id (no principal) ──► mirror only       │
 edit server ────► no principal, buffer held                    │
                                                                 ▼
 Lisp runtime ─► request{package?, invoke?} ─► LispHost::principal_of
 (owner or         preceded by chain{id,[P..]}    1 named non-owner pkg
  sandbox)                                       2 owner runtime: chain[0]
                                                 3 live invoke's principal
                                                 4 owner pkg named → owner
                                                   else (unknown)
                                                         │
                                                         ▼
                                    Editor::with_chain(P, chain)  ← sets AMBIENT:
                                     acting, acting_chain,           broker.on_behalf,
                                     broker.chain                    kills marking
                                                         │
             ┌────────────────────┬──────────────────────┼─────────────────────┐
             ▼                    ▼                      ▼                     ▼
      run_with(name)        apply_batch_as         query_mut          ProcessAccess::check
      kmacro gate           effect class of        web_refuse_reading  code hold, trust,
      `.` gate              the invoke             (page grant by      principal's grant,
      principal_may_run_lisp                        page.url host)     each on_behalf/chain
      principal_may_run ×links                                         link's grant, policy
      (owner-only lists,
       EDITS_ONLY, FILE_COMMANDS,
       prompt opener, package-set)
             │
             ▼
      native handler runs with the owner's rights; whatever it defers must
      copy `acting` into its own queue item, or it runs as whoever is acting then

 In the runtime, separately: Racket guard of current-package (files, net),
 inspector protecting current-package/current-chain, thread per guarded call;
 in the sandbox, Seatbelt around all of it.
```

## 2. Where it is ambient authority

Ambient authority is a right exercised because of who you are and the context you are in,
rather than because you hold a reference to the thing. By that definition the core of
edom's model is ambient. In detail:

1. **The owner is an absence.** `acting: Option<String>` with `None` as the owner
   (`core/src/principal.rs:402`), and `with_principal(None, f)` meaning "leave as is"
   (`:426-431`). The value that grants everything is the one you get by not setting
   anything. SEC-0166 inverted this for the Lisp host's entry, but the core still has 47
   reads of `acting_principal()`/`deferred_principal()` in 20 files, each a place where a
   forgotten `with_principal` around deferred work is the owner. helia's rerun
   (`packages/helia/src/lib.rs:1004-1022`), auto-revert (`core/src/auto_revert.rs:777`), a
   preview's visit (`core/src/pickers/mod.rs:855-895`) and the keymap-wait replay
   (`lisp-host/src/session.rs:1106`) all run under "whoever acts now". Today each happens to
   be right; none is right by construction.

2. **Identity is a string written by the party being judged.** The `package` field is the
   runtime's claim (principals §3, "the runtime's claim of whose code makes the request").
   In the owner runtime that claim is protected only by Racket's inspector and
   `protect-out` (`lisp/runtime/package.rkt:42`), in a heap shared with the guarded code; the
   threat model (Known limits) calls this guard best-effort. In the sandbox, any name the
   sandbox holds is accepted (`lisp-host/src/host.rs:557-566`), so a package that escapes
   the in-process guard there can sign as any sibling, and use that sibling's `process`
   grant, which is a code-execution grant (broker D27; threat model "A process grant is a
   code-execution grant"). With no package list, any claim is taken
   (`known_package_of`, `lisp-host/src/host.rs:3529-3535`).

3. **Identity travels in a side channel.** The chain is a separate `chain` notification
   that applies to the next request id (`lisp-host/src/host.rs:2008-2029`); in the runtime it
   is a dynamic parameter (`lisp/runtime/package.rkt:91`), kept by hooks, timers, callbacks
   and advice because the runtime wraps them (`client.rkt:1219-1228`, `:1328-1330`). A
   closure the owner's code stores in an ordinary variable while it runs for package P, and
   calls later from a key, runs as the owner. R66 covers what is *registered*, not what
   flows through data. This is the general shape of D31 and D39: dynamic scope does not
   follow values.

4. **The same person is decided in two places that can disagree.** The core holds a chain;
   the Racket guard knows only `current-package` (principals D34's resolution: "the guard
   does not know the chain: Q's library code that P's command calls reads Q's granted files
   with P's arguments in Racket; the core's checks hold"). Grants are copied to the runtime
   by message (`send_grants`), so there are two copies of policy; in the sandbox `net`
   grants exist in the core and mean nothing (broker D26).

5. **Remote control is a time window.** `serving` is a flag around the session's call
   (`lisp-host/src/session.rs:1139-1167`); work that outlives it reverts to the owner unless
   someone copied the principal (principals D12, D41; `after_command` runs after `serving`
   is cleared, `session.rs:1143-1144`). `approved` is per request but read through
   `taking`/`feeding`, which are again "the one now".

6. **Rights are name lists, checked per request.** `EDITS_ONLY` (`core/src/principal.rs:41`),
   `FILE_COMMANDS`, the owner-only lists, `ANSWER_KEYS`, `reserved_layer`, the `package-set`
   special case. A new native command is either forgotten (refused to packages: safe) or
   added to a list by someone judging it safe (a review step with no checker). And the
   rights that matter are about *objects* (this file, this page, this process, the owner's
   setting) but are checked as *names*: a setting is the package's if it is its definer,
   which made "become the definer" the attack (principals D40, R68); a page's host comes
   from `page.url`, set from the edom script's `Meta` report (`core/src/web.rs:1859-1866`),
   sound only because `pushState` cannot change origin, an invariant edom does not check
   against WebKit's committed URL.

7. **Every new mechanism needs its own gate.** Macros (`kmacro_may_run`), `.`
   (`evil_dot_may_run`), previews (R58, R67), parked prompts, mode bodies (D41), lazy calls
   (R49.1), keymap waits (R49.2), `create-buffer` (D36), `subscribe` (D36), settings (D40):
   each was found by a pass and given a rule. principals.md has 68 rules and about 40
   divergences; about 19 of the 75 SEC decisions since SEC-0091 are about attributing a
   request to someone.

8. **Owner proof is inferred, not carried.** grants-trust R48 says a key's source should be
   recorded with the key; the code decides by who is acting (`core/src/minibuffer.rs:119-131`).
   The edit server opens files for any terminal program with no principal
   (`core/src/edit_server.rs:672-765`), contained by the hold rather than by identity.

9. **Native packages hold the whole broker.** `Ed::broker()` and a re-exported
   `NetPrincipal::Owner` (`packages/api/src/lib.rs:82-135`); `start_process_to` takes a
   principal the caller picks. This is a choice (native code is trusted), but it means the
   choke point's "principal" for native work is self-declared.

### Why the holes keep appearing

The decision "may this happen" is a function of (request kind, principal, path, object). The
model computes the principal *again at every boundary* from context: a name, a flag, the
last request, the current invoke. Context can be stale (an ended invoke, D14, D37), missing
(a hook run, a thread, D26), or forged (a name from a compromised runtime, broker D27). The
number of places that must reconstruct it is (request kinds, about 20) × (paths, about 15),
and each new feature adds a row or a column. The boundary suites
(`lisp-host/src/boundary_tests.rs`, 15 tests; `tests/integration/tests/boundary.rs`, 11)
sample that space; they do not cover it.

This is the confused deputy (Hardy, 1988) in its textbook form. The deputy (the core, or
the owner's Lisp) holds the owner's authority; a client names an object (a path, a buffer
id, a command, a setting) and the deputy uses *its own* authority on it. Every fix so far
asks the deputy to remember who the client was. The chain intersection of SEC-0167 is
stack inspection, the model of Java's SecurityManager and .NET's Code Access Security: each
frame's principal must be permitted, with `doPrivileged`-like exceptions (edom's "remote
control's own plumbing runs as the owner", principals R14). Java deprecated the
SecurityManager in 2021 (JEP 411) because, after 25 years, it was rarely configured
correctly and its checks were missing in places nobody had found. The lesson is not that
edom's checks are wrong; it is that their correctness is a global property of the code base
that no local review establishes.

What the model gets right, and any replacement must keep: the core is the only place that
starts programs; questions are owner-only and typed; the default is deny; deferred work
records a principal in most places; the sandbox is an OS boundary; native code and init
files are honestly declared fully trusted.

## 3. Comparison

- **Object capabilities** (KeyKOS, E, Mark Miller's *Robust Composition* 2006, Agoric's
  SES/Hardened JavaScript, Spritely Goblins). Authority is a reference: you can affect what
  you hold a reference to, and only that; designation and authority travel together, so the
  confused deputy cannot arise (the client hands the deputy the reference it holds). No
  "who are you" question exists. Their reading of edom: D27 (impersonation of a sibling),
  D32 and D34 (borrowed grants), D33 (owner commands open by name), D38 (check one path,
  open another), D40 (take over a setting by name) all come from naming things by string
  in a shared namespace. SES specifically: guarded and unguarded code in one heap is
  workable only if the shared globals are frozen (`harden`) and the guarded code gets no
  ambient globals; edom's Elisp shares a mutable obarray, hook lists and the load path
  (SEC-0084, SEC-0092), which SES would say cannot be made safe by wrapping.
- **WASI and the component model.** A module gets nothing at start but what the host
  passes: preopened directory handles, sockets, typed resource handles. No path names
  outside a preopen resolve. Its reading: grant files as directory handles the broker
  opens once (`openat` below a held descriptor, no re-resolution), which is what R67's
  "open component by component from the granted directory" asks for, done once in the
  broker instead of per command.
- **Deno.** Per-process flags (`--allow-read=DIR`, `--allow-run=git`), prompts at first use,
  no per-module identity. Its reading: identity per process is enough if each principal is
  its own process. It also documents that `--allow-run` amounts to all permissions, as
  edom's threat model does for `process`.
- **Browser extensions** (Manifest V3). Each extension is its own origin and process;
  content scripts run in an isolated world in the page and can only message their own
  extension; host permissions are per origin, granted at install or at use (`activeTab`:
  a user's click on the extension grants that tab for that moment). Their reading: a
  package's identity is its origin/process; `activeTab` is the powerbox pattern for
  edom's "the owner picked this file in the package's prompt".
- **Android, iOS, macOS TCC.** Identity is the app's signed process; permissions are
  per app, asked at use, revocable; the system picker (photos, documents) grants access to
  exactly what the user picks without a permission at all. Their reading: same two points,
  process identity and picker-as-grant.
- **Emacs.** No model: every package has the user's full authority, by design. edom's
  Elisp-compatibility goal pulls towards this for libraries the user's own code calls.
- **VS Code.** Workspace trust (Restricted Mode) for the project's code, the same idea as
  edom's trusted directories; extensions run in a shared extension host process with full
  Node rights, no per-extension isolation. Its reading: what VS Code protects is the
  *workspace* boundary, and it accepted that extensions are trusted code. edom aims higher
  for fetched packages, and should achieve it by process, as VS Code's web worker host does,
  not by in-heap guards.
- **Neovim.** None: plugins are trusted Lua.

The common verdict: systems that succeed at isolating untrusted extensions make the
principal a process (or an origin, or a vat) and the right a handle; systems that rely on
working out the caller inside a shared runtime (Java, .NET CAS) gave up.

## 4. Options

Constraints on every option: the owner's config (`~/dotfiles/edom/{init,keys,commands}.rkt`:
`#lang control`, `use-package` of native packages, `setopt`, `define-command` with
`run-command`, `remote-control-methods '(open)`) keeps working unchanged; Elisp packages
keep Emacs's calling conventions; no new work on the key path (invariant 5).

### (a) Keep the model, hardened

**Changes.** One decision function `decide(Request) -> Decision` over an exhaustive
`enum RequestKind` (no `_` arm) in the core, called by the host and every core entry;
`acting` replaced by a non-optional `Principal` enum (`Owner(OwnerProof)`, `Package(Id)`,
`RemoteControl(RequestId)`, `Page(ViewId)`, `Unknown`); every deferred-work struct gets a
required `principal` field (no `Default`); chain intersection in the Racket guard too (the
guard receives the chain); key source recorded (grants-trust R48); a generated boundary
suite over kinds × principals × paths.

**Fixes.** The forgotten-principal class in the core (D12, D41, helia, preview visit) at
compile time; D34's guard half; R48.

**Still missing.** Forged identity from a runtime that hosts the code (broker D27; the
owner runtime's reliance on `protect-out`); data-flow laundering through the owner's
variables (point 3 above); name-based object rights (D40-like takeovers of things not yet
listed). The two-layer disagreement remains, now with three copies of the chain.

**Cost.** Large refactor of the core's 47 ambient reads and the host's dispatch; one to two
weeks. **Risk to daily use:** none visible. **Latency:** none.

### (b) Capability tokens everywhere

**Changes.** Every request carries handles the core minted for its holder: a buffer handle
(not a buffer id), a directory handle, a page handle, a process handle, a command handle, a
setting handle. No name-based access. A package receives at load: a handle to its own
directory, its own settings and keymaps, and a "current buffer" handle per invoke. It gets
more through powerbox prompts (the owner picks a file, a buffer, a page) or by declared
grants turned into handles at load. The owner's code holds root handles.

**Fixes.** The confused deputy by construction; impersonation (a handle is unforgeable
whatever name is written); TOCTOU on paths (the broker holds descriptors).

**Cost.** A protocol redesign: every message kind; every Elisp primitive that takes a
buffer name or file name must map names to handles inside the runtime, which reintroduces a
name table per principal (Emacs code is entirely name-based: `(get-buffer "*scratch*")`,
`(find-file "~/x")`). Months. **Risk:** Elisp compatibility suffers wherever a package
reaches by name what it was not handed; many Emacs packages do.

### (c) Hybrid: capabilities for high-value objects, identity for the rest

**Changes.** Files, network, processes, pages, secrets, the owner's commands and his
settings are reached only by handle (directory handles from the broker, process handles
for started programs, page-read handles per site, command handles for the owner's commands a
package was granted, setting handles for the settings a package defined). Buffer text,
point, the commands in `EDITS_ONLY`, keymaps of one's own: identity plus effect class as
today. A file prompt opened by a package returns a file handle for what the owner picked.

**Fixes.** The serious findings were all high-value objects: D32, D33, D34, D38, D40, broker
D27's damage (a sibling's grant is a handle the sibling holds, not a name to sign as), the
page host question. The remaining identity-based part (edits) has lower stakes.

**Cost.** Moderate: the file, process and page paths already funnel through the broker,
the choke point and `refuse_pages`; turning their grants into handles is local. Elisp
compatibility: Elisp's `insert-file-contents` keeps taking a path, resolved inside the
package's own runtime against the handles it holds (the WASI preopen model). **Risk:** the
identity part still needs (a)'s discipline; without process isolation the identity of who
holds a handle is still a claim.

### (d) Process isolation only

**Changes.** Every principal other than the owner runs in a process the OS confines; the
owner runtime runs no guarded code at all: no `#:load-path` guarded packages, no
`elisp-package` libraries of others, no remote `eval`. A connection *is* a principal: the
host knows who sent a request because of the socket it came on, and ignores the `package`
field except as a label. Packages that share a runtime share a principal for grants.

**Fixes.** Impersonation and every "the runtime claimed" finding (D26, D31, D34's guard
half, D39, broker D27 once powers get their own runtime, broker R78, SEC-0084, SEC-0092,
SEC-0105's in-heap cases); the in-process guard becomes defence in depth rather than the
boundary; the guard thread per cross-principal call (4 to 5 µs, `docs/design/measurements.md`,
"A call across principals") disappears from the owner runtime.

**What it costs for Elisp.** Libraries the owner's own Elisp calls directly (dash's `-map`
in his init) cannot be in another process without an RPC per call and without passing
closures across processes. There are only two honest answers: such a library is the
owner's code (approved by content hash, like a `code` grant), or the owner's Elisp that uses
it runs in the sandbox with it. Big packages that run on their own (a magit, an org) go to
the sandbox with their own copy of their dependencies. Memory: about 140 MiB per runtime
(SEC-0108, SEC-0150 measurements); one sandbox for all packages without powers, one each
for packages with process, file or network grants.

**Risk.** For the owner today, none (no guarded Lisp in his config). For later: an Elisp
library approved as his runs with his rights; that is Emacs's model, explicitly chosen.

## 5. Recommendation

**(d) for who, then (c) for what, with (a)'s typed core underneath.** In order, so that
edom works and is tested after each step. Process boundaries make identity a fact; handles
make the high-value rights unborrowable; the typed core stops "nobody" being the owner.
Full capability tokens (b) are not worth the Elisp breakage: buffer text and editing
commands are low-value, and identity is adequate there once identity is a fact.

### 5.1 Migration

**Step 1. One principal per connection (2 to 4 days).**
- The owner runtime loads only init files and edom's Lisp. `#:load-path` packages and
  `elisp-package` libraries load either in the sandbox, or, for a library the owner's code
  calls directly, as *owner libraries*: approved by content hash once (the existing `code`
  grant and `package-trust` question), then unguarded, recorded in `list-packages`.
- Remote control's `eval` moves to a confined runtime of its own (broker R50 already names
  "the remote-eval runtime"), started only when `eval` is in `remote-control-methods`.
- The host takes the principal of every request from its connection: the owner runtime is
  always the owner (the `package` field becomes a label for messages and `describe-key`);
  the sandbox is its package (or `(unknown)` when shared and unnamed). `principal_of`'s
  steps 1, 2 and 4 go; the chain notification is needed only within a shared sandbox.
- Tests: the existing boundary tests rewritten for connections; a new test that the owner
  runtime refuses to load a guarded file.
- Closes: principals D15 (guard escape reaches the owner), the guard-dependence of R7, D26,
  D31, D34 (guard half), D39, broker D39 and R78 in the owner runtime; makes SEC-0084,
  SEC-0092, SEC-0105, SEC-0148 moot for the owner runtime. Owner's config: unchanged.

**Step 2. A runtime per powered package (3 to 5 days).**
- A sandboxed package with any `process`, `file` or `net` grant gets its own sandboxed
  runtime; packages with none share one. A grant to a package in the shared runtime moves
  it to its own at the next load. A setting `sandbox-max-runtimes` (default 8) caps the
  count; past it the owner is asked.
- Brokered network (`fetch` through `NetAccess::fetch_as` for the package) so `net` grants
  mean something in the sandbox.
- Closes: broker D27, D26; makes `(unknown)` in the sandbox a principal with nothing to
  steal.
- Built 2026-11-26 (SEC-0170): `page` grants count as powers too; the cap defaults to 4,
  and past it a package waits to load and says so rather than asking the owner.

**Step 3. A typed principal in the core (1 to 2 weeks, mechanical).**
- `enum Principal { Owner(OwnerProof), Core(Feature), Package(PackageId), RemoteControl(RequestId),
  Page(ViewId), TerminalProgram(TermId), Unknown }`; `OwnerProof` constructible only by the
  front end's key, click and menu events and by the owner runtime's connection.
- `Editor::acting` becomes `Principal` (not `Option`); `with_principal` takes a `Principal`;
  `acting_principal()` returns one. Every deferred-work type (`LazyCall`, `KeymapWait`,
  mode bodies, `AfterTrust`, timers, prompt actions, held remote work, the edit server's
  visits, auto-revert's reverts as `Core`) has a required `principal` field.
- Key source recorded with the key (grants-trust R48); `refuse_unless_owner` checks
  `OwnerProof`, not `acting.is_none()`.
- `serving` becomes `Principal::RemoteControl(request)` carried in the queued work, so what
  outlives serving keeps it.
- One `decide(principal, chain, RequestKind, object) -> Result` in `core/src/principal.rs`
  over an exhaustive `RequestKind`; the host and core entries call it, and nothing else
  reads `acting`.
- Closes: principals D12, D30, the remaining R49 paths (helia's rerun, preview visit,
  keymap replay), remote-control D28; grants-trust R48.
- Built 2026-11-26 (SEC-0171): `Principal { Owner(OwnerProof), Core, Package, RemoteControl(request),
  Page, Unknown }` (no `TerminalProgram`: the edit server's visits run as `Core`, held);
  `Editor::decide(request, kind)` over 20 request kinds; P3, P4, P5, P7, P9 and P12 are
  principals R75 to R82. D42 stays for step 4.

**Step 4. Handles for high-value objects (2 to 3 weeks).**
- Files: the broker opens a granted directory once and serves requests with `openat`
  below that descriptor, no link following (closes D6, R32/R67 generally). File grants in
  the owner runtime are moot (step 1); in the sandbox they are the brokered path already.
- Powerbox: a file prompt opened by a package returns a one-file handle for what the
  owner picked, valid for that invoke (or `always` if he says so).
- Programs: a process grant may name a program and, optionally, an argument pattern the
  package declares; the question states plainly when the program can run arbitrary code.
- Pages: the page grant's host from WebKit's committed URL, not the script's `Meta`.
- Owner's commands and settings: reached by a package only through a handle minted by a
  `command` grant or by being the setting's definer at creation (no later takeover).
- Native packages: `Ed::broker()` replaced by narrower facades per package (its program
  list, its settings); `NetPrincipal::Owner` not re-exported.
- Closes the D32/D33/D38/D40 family by construction.
- Built 2026-11-26 (SEC-0172): directory handles held by the grant (broker R80 to R82),
  the powerbox for the session (grants-trust R58), programs decided by `decide` with
  argument patterns and the owner's code holding every program (R83, R56, R57), pages by
  the committed URL (browser-security R55), command grants bound to their definition and
  settings to their maker (R84, R85), and one facade per capability for native packages
  (api R49). Left: R32's native file commands for a guarded principal still open by name
  (D6 narrowed), network handles are host names (D52), a native package names its own
  principal (D53).

Effect classes stay what they are good for: confirming `external` commands in macros,
`.` and agent runs, and bounding a Lisp command's own batches. They stop being part of the
answer to "may this principal do this", which they never were for guarded principals.

### 5.2 Invariants for principals.md

Each is phrased to be checked by a test.

- **P1 Connection identity.** The principal of every request the host serves is determined
  by the connection it arrived on (and, in a shared sandbox, by the package the runtime
  names among those assigned to that connection). A request from the owner runtime is the
  owner's; a request from any other connection is never the owner's, whatever it names.
- **P2 No guarded code with the owner.** The owner runtime refuses to load any file that is
  not an init file, edom's own Lisp, or an owner library approved by content hash.
- **P3 Owner proof.** Only `OwnerProof` makes a request the owner's in the core; it is
  created only by a front-end input event or the owner runtime's connection. No default,
  `None`, absence of a field or end of a window yields it.
- **P4 Deferred work carries its principal.** Every queued work item has a principal field
  set when queued, and runs under exactly that principal; there is no "the one acting now"
  at run time.
- **P5 Path independence.** For a given principal, chain, request kind and object, the
  decision is the same whatever path delivered the request (key, invoke, hook, timer,
  callback, thread, prompt, preview, macro, `.`, lazy call, replay, mode body, socket).
- **P6 Intersection.** A request is allowed only if allowed to every principal of its
  chain; the owner adds no rights and removes none.
- **P7 One decision point.** Every request kind is decided by `decide`; the `RequestKind`
  match has no wildcard arm; no other function reads the acting principal to grant
  something.
- **P8 Handles for high-value objects.** A principal other than the owner reaches a file,
  directory, program, network host, page, secret, owner command or owner setting only
  through a handle it was given (by a grant or by the owner's pick); a name it supplies is
  resolved only within its handles.
- **P9 Unknown holds nothing.** `(unknown)` holds no grant, is never asked about, defines
  nothing, and owns no handle.
- **P10 One copy of policy.** A grant is enforced at exactly one layer for each object
  kind (the broker for files and network in the sandbox, the choke point for programs);
  the Racket guard and Seatbelt only refuse more, never allow more.
- **P11 Grants per process.** Packages sharing a runtime hold no grants except edits; a
  package with a grant has a runtime of its own.
- **P12 Owner-only decisions.** Grants, trust, package trust, quitting, restoring and
  clearing are changed only by a request carrying `OwnerProof` from a front-end event, not
  the owner runtime's connection alone (his init file may ask, not answer).

### 5.3 Boundary-test matrix

Write it as one table-driven suite that crosses the three axes and asserts the result from
an `expected(principal, kind, object)` function that does not take the path, so that P5 is
what is tested.

- **Principals** (11): owner key; owner init code; owner library; sandboxed package A
  (no grants, shared runtime); sandboxed package B (with grants, own runtime); A running
  B's command; B's function in the owner's command (should be impossible after step 1:
  assert the load is refused); remote control `run`; remote control `keys`; remote control
  `eval`; `(unknown)`.
- **Request kinds** (16): edit own buffer; edit another's buffer; edit an owner-only buffer
  (rebase list); query text; query a page; read/write a file in grant; outside grant; start
  a program; network; run an owner native command (external); run an owner Lisp command;
  open/accept a prompt; bind a key in the owner's layer; define a setting with an owner's
  name; set an owner's setting; change grants or trust.
- **Paths** (14): directly; inside its invoke; inside another principal's invoke; hook run;
  timer; process callback; thread after the invoke ended; parked prompt resumed; prompt
  action; preview; keyboard macro played by the owner; `.` by the owner; lazy call;
  keymap-wait replay; mode body.

That is 11 × 16 × 14 = 2464 cells, of which many are unreachable by construction (a page
cannot run a timer); the suite should list those explicitly as unreachable and assert the
mechanism refuses them (for example, the sandbox cannot send a `chain` naming the owner).
The reachable cells run in a few seconds with the `GuardedHost` harness
(`tests/integration/src/boundary.rs`) extended to start two sandboxes. Today's 26 boundary
tests become rows of it.

### 5.4 What this does not fix

Information flow: the owner's code that reads text a package wrote and then acts on it
(a command line in a buffer, a URL in a variable) acts with the owner's rights. No access
model fixes this; it is the "malicious file" attacker of principals R46 and stays a
per-feature concern (the hold, buffers that take only the owner's edits, R44).

Native packages and init files remain fully trusted, as the threat model says.
