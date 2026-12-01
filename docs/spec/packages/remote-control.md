# The remote-control package

The package `remote-control` (`packages/remote-control`) holds the owner's switches for the
control socket through which tools outside edom (`edom-ctl`, Claude Code) drive the running
edom (decisions 0070, 0128, 0135; SEC-0104). The server, its wire protocol, its
authorisation and its log are the core's (`core/src/remote_control.rs`) and are specified in
the remote-control platform specification; how to use it is
[`docs/reference/remote-control.md`](../../reference/remote-control.md).

## 1. Scope

In scope: the package's manifest, its one mode and its three settings, what each switch
does to the server, and who may set them.

Not in scope: the socket's directory, token, framing, methods, errors, prompts, the
`*remote-control*` log and the `eval` guard (the platform specification); the client
`edom-ctl`.

## 2. Terms

- **Server**: the core's remote-control listener.
- **Client**: whatever connects to the socket; its principal is `remote-control`, the
  package's name (`PACKAGE`).
- **Scoped method**: one of `open`, `run`, `keys`, `query`, `eval`, `subscribe`
  (`METHODS`). `version`, `cancel` and `unsubscribe` are never scoped.
- **Owner's value**: as in `spec/packages/api.md` (Terms).

## 3. Interface

Manifest: name `remote-control`, `enabled_by_default = false`, no programs, hosts, paths
or dependencies.

### Mode

| Name | Kind | Effect | Default | Keys |
|---|---|---|---|---|
| `remote-control-mode` | global minor mode | `external` | off | none |

Its state is the core's: on is `Ed::set_remote_control(true)`, off
`Ed::set_remote_control(false)`, and its value `Ed::remote_control_on()`. Turned on with
`(remote-control-mode 1)` in an init file, `M-x remote-control-mode`, or by setting
`remote-control-mode` to `#t`.

### Settings

| Name | Kind | Default | Set by |
|---|---|---|---|
| `remote-control-grants` | list of `processes`, `network`, `files`, `external` | `()` | the owner only |
| `remote-control-methods` | list of `open`, `run`, `keys`, `query`, `eval`, `subscribe` | all six | the owner only |
| `remote-control-reads` | boolean | `#f` | the owner only |

### Rust

`PACKAGE = "remote-control"`, `MODE = "remote-control-mode"`, `CAPABILITIES` (the four
grant names), `METHODS` (the six scoped methods), `package()`.

No commands besides the mode's, no hooks, services, faces, segments or keymaps.

## 4. Behaviour

- **R1.** The package MUST be off by default: in a new session it is registered and not
  enabled.
- **R2.** Enabled, the server MUST NOT listen until `remote-control-mode` is on; the mode
  MUST be off after enabling.
- **R3.** Turning `remote-control-mode` on MUST start the server (its socket and token
  files appear); turning it off MUST stop it and remove both files.
- **R4.** Disabling the package MUST stop the server.
- **R5.** `remote-control-grants` MUST be read by the server when it decides, never
  copied: `external` lets the client run `external` commands and type into terminals and
  pages without being asked; `processes`, `network` and `files` are handed to `eval`'s
  guard. Changing it MUST call `Ed::remote_control_grants_changed`, which sets the
  principal's blanket grant of kind `process` iff the list holds `processes`.
- **R6.** `remote-control-methods` MUST limit the scoped methods the server answers to
  those listed; any other scoped method is refused `not-allowed` with a message naming
  `remote-control-methods`. `version` reports the list as `allowed`. A value that is not a
  list is read as all six.
- **R7.** With `remote-control-reads` `#f`, `query`, `eval` and `subscribe` MUST be refused
  `reads-off`, and `run`, `keys` and `open` MUST answer only whether they were done.
  `version` reports it as `reads`.
- **R8.** None of the three settings MAY be set by the client (`package-set` by its own
  name or its full name, `setq-local`, `eval`'s `setopt`) or by a command run while the
  server serves a request; such a value is refused and the old one kept.
- **R9.** The owner's value MUST be accepted for each (init file, `package-set` outside a
  request).
- **R10.** Disabling the package MUST take back the blanket grant of R5, whatever the
  setting still says (`spec/packages/api.md#R17`): the core drops every blanket of a
  package it disables.
- **R11.** Enabling the package MUST give the blanket grant of R5 from the setting's value
  then, set before or not (`enable` calls `Ed::remote_control_grants_changed`).

### Second pass (2026-11-21)

- **R12.** The empty list MUST be a value of its own for each list setting, never "unset":
  `remote-control-methods` set to `()` MUST leave the client only `version`, `cancel` and
  `unsubscribe` (every scoped method refused `not-allowed`, `version`'s `allowed` is `[]`);
  `remote-control-grants` set to `()` grants nothing. Putting the default back is
  `package-set` of the default value, not of `()`.
- **R13.** Each list MUST hold only its choices (`CAPABILITIES`, `METHODS`); any other
  element, or a value that is not a list, is refused `bad-input` and the old value kept.
  Repeated elements count once. `remote-control-reads` takes only `#t` or `#f`.
- **R14.** R8's refusal MUST be `not-granted`, with the message
  `remote-control-KEY is the owner's to set (in an init file, or with M-x package-set): not ORIGIN`,
  for every origin that is not the owner's: a guarded package's code (`use-package`,
  `elisp-package`, `--package`), the client by any path (`package-set` by either name,
  `setopt`, `setq-local`, `customize-set-variable`, a command it runs or a key it types that
  answers a prompt). A value from the session file or an init file is the owner's.
- **R15.** Turning `remote-control-mode` on in a session with no directory to listen in (a
  headless session that keeps nothing) MUST NOT listen and MUST NOT fail; it listens once the
  front end gives the directory. Turning it on when the server cannot start (the directory
  not private, the socket not made) MUST say why and leave the mode off: the mode MUST be on
  exactly while the server listens or waits only for its directory.
- **R16.** After the package is disabled and enabled again, the mode MUST be off (R2) and the
  token MUST be new when it is next turned on (the platform specification's token rule).
- **R17.** The package MUST NOT itself read anything from the client or the socket: every
  byte from outside is the core's server's, bounded there (`spec/platform/remote-control.md`).
  The package's only inputs are the owner's three settings and the mode.

### Third pass (2026-11-21)

- **R18.** Narrowing a switch MUST act on what the client holds already, not only on its
  next request: removing `subscribe` from `remote-control-methods` MUST end every
  subscription at once, as turning `remote-control-reads` off does (R7); removing any other
  method refuses it from the next request on, on every open connection.
- **R19.** Only the owner MAY turn `remote-control-mode` on: its command is `external`, so a
  guarded package and the client run it only as spec/security/principals.md#R17 allows, and
  its setting (a core setting, `remote-control-mode`) MUST be refused for every origin that
  is not the owner's, as R14's are. A mode's setting turns it on without its command
  (`core/src/mode.rs` `set_mode` checks no effect class), so the refusal is the settings'
  check (spec/input/settings-hooks-modes.md#R75 for a guarded package), not the command's.

## 5. State and persistence

The package keeps no state of its own. Its settings are kept by the core with the other
packages' (set again at every start from the init file); the blanket grant is never written
to the grants file. The server's files (`ctl.sock`, `ctl.token`) are the platform
specification's.

## 6. Errors

None of its own. Setting a value of the wrong kind is the core's `bad-input`
(`spec/packages/api.md#R23`); the server's errors (`not-allowed`, `reads-off`, ...) are the
platform specification's.

## 7. Security

The package is the owner's switch on a way into the session from outside, so: off by
default (R1), not listening when enabled (R2), and every switch is the owner's alone (R8).
Defaults are the narrowest that work: no grants, no reads. `remote-control-methods`'
default is all six methods; scoping it to `'(open)` leaves the client nothing to probe
with, and `'()` leaves it only `version` (R12).

The attacker here is the client and any non-owner code that would widen it: neither may
set the three settings (R8, R14), and a switch the owner meant to close (an empty list)
MUST close (R12). A failed start never reads as listening (R15).
A switch the owner narrows narrows what the client already holds (R18), and only the owner
turns the socket on, by any path (R19).

## 8. Performance

None.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `tests/integration/tests/remote_control.rs::off_by_default_nothing_listens`; `packages/dist/src/lib.rs::tests::the_core_list_is_remote_control_off_by_default` |
| R2 | `tests/integration/tests/remote_control.rs::off_by_default_nothing_listens`; `shell/tests/ctl.rs::edom_ctl_round_trips` |
| R3 | `tests/integration/tests/remote_control.rs::off_by_default_nothing_listens` |
| R4 | `tests/integration/tests/remote_control.rs::off_by_default_nothing_listens` |
| R5 | `tests/integration/tests/remote_control.rs::an_external_command_waits_for_the_owner` (`external`), `::eval_runs_as_the_principal_under_its_grants_and_is_undone` (`processes`), `packages/remote-control/tests/grants.rs::the_processes_grant_holds_only_while_the_package_is_enabled` (the blanket); `network` and `files` unchecked here |
| R6 | `tests/integration/tests/remote_control.rs::the_owner_scopes_the_methods` |
| R7 | `tests/integration/tests/remote_control.rs::actions_only_by_default_nothing_is_read_back` |
| R8 | `tests/integration/tests/remote_control.rs::the_client_cannot_turn_reads_on` (reads), `::the_owner_scopes_the_methods` (methods), `::eval_runs_as_the_principal_under_its_grants_and_is_undone` (grants through `eval`) |
| R9 | `tests/integration/tests/remote_control.rs::the_client_cannot_turn_reads_on`, `::the_owner_scopes_the_methods` |
| R10, R11 | `packages/remote-control/tests/grants.rs::the_processes_grant_holds_only_while_the_package_is_enabled` |

| R12 | `packages/remote-control/tests/settings.rs::the_empty_list_closes_every_method_and_grants_nothing`, `::reload_init_puts_a_list_settings_default_back` |
| R13 | untested (the kind check itself: `spec/packages/api.md#R23`) |
| R14 | `tests/integration/tests/remote_control.rs::the_client_cannot_turn_reads_on`, `::the_owner_scopes_the_methods` (the client, not the message's kind); a guarded package's value untested |
| R15 | `packages/remote-control/tests/settings.rs::a_failed_start_leaves_the_mode_off` |
| R16 | untested |
| R17 | none needed (a statement of scope; no socket code in `packages/remote-control/src/lib.rs`) |
| R18 | unchecked |
| R19 | unchecked |

Unchecked: R18, R19; R5 for `network` and `files`; R6's "not a list is all six" (unreachable while
R13's kind check holds: only an unregistered package reads as all six); R13, R16;
R14 for guarded packages.

### Tests to tag

These check a rule here and carry no `// spec: packages/remote-control#Rn` comment (their
tags, where they have any, are the platform specification's):
`tests/integration/tests/remote_control.rs::off_by_default_nothing_listens` (R1 to R4),
`::an_external_command_waits_for_the_owner` (R5), `::eval_runs_as_the_principal_under_its_grants_and_is_undone` (R5, R8),
`::the_owner_scopes_the_methods` (R6, R8, R9, R14), `::actions_only_by_default_nothing_is_read_back` (R7),
`::the_client_cannot_turn_reads_on` (R8, R9, R14); `shell/tests/ctl.rs::edom_ctl_round_trips` (R2);
`packages/dist/src/lib.rs::tests::the_core_list_is_remote_control_off_by_default` (R1).

## 10. Divergences

Found in the third pass (2026-11-21); the rule stands, the code is to follow.

- **D3: resolved on 2026-11-22 (branch `data-and-packages`), untested.**
  `remote_control_events` ends every subscription at its next look when `subscribe` is no
  longer among the methods allowed, as when reads are off. The text as found:
- **D3 (R18).** `remote_control_events` ends subscriptions only when reads are off
  (`core/src/remote_control.rs:2496-2509`); `remote_control_method_allowed` (`:1314`) is
  asked only when a request arrives (`:1671`), so a subscription made while `subscribe`
  was listed keeps receiving events after the owner removes it.

Resolved on 2026-11-21:

- D1 (R12): a stored `()` read as unset for every package setting. A package setting whose
  kind takes a list (`SettingKind::takes_empty_list`) now keeps `()` as the empty list, and
  `reload-init` puts such a setting's default back by removing its value
  (`Editor::package_unset`), not by setting `()` (spec/packages/api.md#R26); tested by
  `packages/remote-control/tests/settings.rs::the_empty_list_closes_every_method_and_grants_nothing`
  and `::reload_init_puts_a_list_settings_default_back`.
- D2 (R15): a failed start left `remote-control-mode` reading as on. Both starts (turning
  the mode on, and the front end giving the directory) now turn it off when the server
  cannot start; tested by `packages/remote-control/tests/settings.rs::a_failed_start_leaves_the_mode_off`.

Ninth pass (2026-11-24), read for a missing value that opens a switch: the three settings
fall back as R6 to R12 say. `remote_control_capabilities` reads anything but a list as no
grants and `remote_control_reads` anything but `t` as off
(`core/src/remote_control.rs:1293-1313`), both closed. `remote_control_methods` reads
anything but a list as all six (`:1317-1325`), open, but only an unregistered package has
no list (R13's kind check), and only this package's mode turns the socket on
(`set_remote_control`, called from `packages/remote-control/src/lib.rs:108`, `:115`, and
the package API's `capability.rs:35`), so a session without the package does not listen.
The rules' tests go through the socket (`tests/integration/tests/remote_control.rs`) or
the package's settings in a real session; R14 for a guarded package's value is untested,
and R18 and R19 are untested at any level. No new divergence. What the switches hold back
is weakened by [remote-control](../platform/remote-control.md) D33: with reads on and
`eval` allowed, a client's evaluation that outlasts its budget is answered as the owner.
