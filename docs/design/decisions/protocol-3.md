# Decisions: protocol version 3 (commands, buffers and elements from Lisp)

Same format as `../decisions.md`. The wire forms are in `../../reference/protocol.md`; this file says why
they are as they are. WV-0012 (`webview.md`) is where the three additions were proposed: a
Lisp command could not run a command by name, could not make a buffer, and walked a page one
node query at a time.

## P3-0001 This is version 3, not an addition to version 2

- **Date:** 2026-11-15
- **Context:** `protocol.md` has one rule: there is no negotiation, both sides must speak the
  same version, and a receiver answers an unknown tag with nothing. Its changelog used
  "revision" for a text change with no change on the wire and a new number for version 2.
- **Decision:** Version 3. A version 2 core would log and ignore `run-command` and
  `create-buffer`, and the runtime would wait for the reply forever; a version 2 runtime
  would queue an `invoke` that names a request behind the command that waits for it, which
  is a deadlock. Neither failure is one the handshake should let happen, so the number
  changes and a mismatch is refused at `hello` as before.
- **Alternatives:** call it additive within 2 because old messages still decode (true for
  decoding, false for behaviour); negotiate capabilities in `hello` (no users yet, and one
  more thing both sides must get right).

## P3-0002 `run-command` runs a command where keys act, on the core's thread

- **Date:** 2026-11-15
- **Decision:** `Editor::run_command_for_invoke` (`core/src/editor.rs`) runs the command
  through the same `run_with` a key uses. The host calls it while it serves the request
  (`lisp-host/src/host.rs`), so a native command runs on the core's thread, to its end,
  before the next message is read. That is what a command from a key costs. On the path of
  a key that runs no Lisp command the change is one `Option::take` per native command (the
  undo group of P3-0004); the host's table of live invokes is touched only when a Lisp
  command is invoked.
- **The buffer must be current.** `buffer` names the buffer the command is to run in,
  default the invoke's, and the request is refused with `not-current` unless that is the
  buffer keys act on. Native commands read `Editor::current`, windows and the evil state
  with it; running one "in" another buffer means making that buffer current, which is what
  `switch-to-buffer` does and what the user would see. So the field is a guard, as `base`
  is for batches: a command that overran its budget while the user moved to another buffer
  does not run `kill-line` there by accident. To act in another buffer a command shows it
  and names it.
- **Alternatives:** make the buffer current for the command and put the old one back (two
  window changes the user did not ask for, and wrong when the command itself switches);
  ignore `buffer` and run wherever the user is (the accident above); a per-command flag
  saying it needs no buffer (most do not care, but the core has no such metadata today).

## P3-0003 Effect classes are ordered in one place and the core enforces the order

- **Date:** 2026-11-15
- **Decision:** `Effect::strength` and `Effect::permits` in `protocol/src/message.rs` are the
  order `pure < local < reversible < external` and the rule "no stronger than the caller".
  The host remembers the declared class of every live invoke and passes it to the core,
  which refuses with `effect-denied` before anything runs; the message names both commands
  and both classes. A nested Lisp command is held to its own declared class in turn, so the
  rule holds down the chain. `create-buffer` is `local`: a `pure` command is refused.
- **The runtime does not check.** It knows the classes of its own commands, but a second
  copy of the order in Racket would be a second place to get it wrong.
- **Not done:** `ops` batches are not held to the class (a command declared `pure` can
  still send an insert). That was so before and is listed as deferred in the changelog.
- **Alternatives:** a partial order in which `external` does not include `reversible` (the
  table in section 8 reads as a ladder, and commands such as `revert-buffer` are both);
  check in the runtime (cannot see native commands' classes without asking).

## P3-0004 What the inner command edits is the outer command's undo step

- **Date:** 2026-11-15
- **Decision:** Batches of an invoke are grouped under `Group::Invoke(id)`. A native command
  run for an invoke records into that same group (`Editor::forced_group`, taken by the
  outermost native command) instead of opening one of its own. A nested Lisp command sends
  batches under its own invoke id; the host maps that id to the invoke a key started
  (`Live::root`) before the batch is applied. So one undo takes back the outer command's
  batches, the native commands it ran and the Lisp commands it ran, however deep.
- **Tests:** `a_command_run_for_an_invoke_joins_that_invokes_undo_step` (core),
  `a_native_command_run_from_lisp_joins_the_undo_step_of_the_lisp_command` and
  `a_lisp_command_runs_lisp_commands_and_all_of_it_is_one_undo_step` (host, fake runtime),
  `a_lisp_command_runs_commands_of_both_lisp_front_ends_as_one_undo_step` (real runtime).
- **Alternatives:** have the runtime tag a nested command's batches with the outer id (the
  runtime would have to know the root, and a batch would no longer say which command sent
  it); one undo step per command (undoing half of what one key did).

## P3-0005 Lisp commands nest, through an invoke that names the request

- **Date:** 2026-11-15
- **Context:** The runtime runs commands on one thread and is in the middle of the outer
  command when it asks for the inner one. The task allowed refusing Lisp-defined inner
  commands; that would have left "call another Lisp command", the common case, undone.
- **Decision:** For a Lisp command the host sends an `invoke` with `(request N)` and
  returns to its loop without waiting; when that invoke answers `done` the host answers
  request `N`. In the runtime the command that waits for reply `N` runs the invokes that
  name `N`, on its own thread, inside the wait (`run-command-request!` in
  `lisp/runtime/client.rkt`). Naming the request, not the parent invoke, is what makes late
  and stray invokes harmless: an invoke for a request nobody waits on is answered
  `cancelled` and not run. The core never blocks on Lisp for this, so invariant 5 holds.
- **Depth.** `MAX_COMMAND_DEPTH` is 8 Lisp commands below the one a key ran
  (`lisp-host/src/lib.rs`); deeper is `too-deep`. Native commands do not count. Racket's
  stack would take far more; the limit is there so that a command that runs itself fails
  with a message instead of filling the core's table.
- **Every request is answered.** If an invoke ends while a nested invoke it asked for is
  still open, the host drops that invoke and answers its request with `cancelled`
  (`LispHost::drop_orphans`).
- **Replies out of request order.** The reply to such a `run-command` comes after the
  replies to the nested command's requests. The runtime matches replies by id, so only the
  sentence in section 6 had to change.
- **Alternatives:** refuse Lisp-defined inner commands; let the runtime call its own
  commands directly without the core (no effect check, no `describe`-able path, and wrong
  for a second runtime later); a second runtime thread per nested command (two commands
  editing at once).

## P3-0006 The budget and `cancel` with a `run-command` in flight

- **Date:** 2026-11-15
- **Decision:** Nothing new waits. The host's `invoke` loop and `pump` serve a
  `run-command` like any request: a native command returns, a Lisp command is an invoke
  sent and remembered. So the budget of the command a key started runs out as before, that
  command goes to the background, and keys are served while the chain is stuck
  (`a_nested_lisp_command_cannot_hold_the_host_and_cancel_ends_the_whole_chain`,
  `a_nested_command_that_never_ends_goes_to_the_background_and_c_g_stops_it`).
- **Cancel.** `C-g` cancels the invokes in the background, which are only those a key
  started. The runtime breaks its command thread; the break stops the innermost command,
  which answers `done cancelled`, and is raised again in the command that waited, until the
  cancelled invoke has answered. Breaks are off in the runtime except in a command's body
  and while it waits, so taking a nested invoke and answering it cannot be separated.
- **A native command is not interruptible** by `cancel`: it runs on the core's thread and
  is over before the next message is read. A slow native command run from Lisp holds the
  core exactly as it would from a key.

## P3-0007 A command that prompts opens its prompt and `run-command` returns

- **Date:** 2026-11-15
- **Decision:** The command runs as it would from a key: it opens the minibuffer and
  returns. The reply is `ok` with `PROMPT` true. The Lisp command goes on; the prompt stays
  open for the user, and what it was for runs when the user accepts it, as a command of its
  own (its own undo step, not the Lisp command's, which is over by then). `PROMPT` is
  whether a prompt is open when the reply is made, not whether this command opened it.
- **Not as suggested.** The suggestion was that the prompt open after the invocation ends.
  It opens at once instead, because that is what the command does and deferring it would
  need a queue of commands to run later, which the core does not have. The visible
  difference: while the Lisp command is still running, the minibuffer is current, so its
  further `run-command`s for its own buffer are refused with `not-current`. Its own edits
  still apply (batches name their buffer).
- **Accepting a prompt from Lisp.** `exit-minibuffer` runs what the open prompt is for,
  which may be a command of any class. `run-command` therefore treats it as `external`
  whatever it declares, so the effect rule cannot be walked around through a prompt.
- **Alternatives:** refuse commands that would prompt (the core cannot know before running
  them); wait for the answer (the core would block on the user inside a request).

## P3-0008 Buffers: one request to make, one query to list, commands for the rest

- **Date:** 2026-11-15
- **Decision:** `create-buffer` makes a fileless buffer in the current workspace with
  initial text and can show it; the `buffers` query lists `(id, name)`. Showing an existing
  buffer and removing one are `run-command`s of `switch-to-buffer` and `kill-buffer`, so no
  requests were added for them. For that `switch-to-buffer` now takes an argument, a buffer
  id or a name, and prompts only without one (`core/src/minibuffer.rs`); `kill-buffer`
  already took a name.
- **Unique names.** The core told buffers apart only when they visit files (`m.rs<dir>`).
  `Editor::unique_buffer_name` does it for fileless ones the way Emacs does: `name`, then
  `name<2>`, `name<3>`. It looks at all buffers, not only the workspace's.
- **Not a transaction**, like every buffer creation in the core. The initial text is what
  the buffer is made with and undo does not remove it.
- **Killing by id** needs `kill-buffer-discard-changes`, which is `external`. A `local`
  command kills by name with `kill-buffer`, which asks before discarding unsaved changes to
  a file. The Racket `kill-buffer` takes an id or a name and resolves the id with one
  `buffers` query.
- **Alternatives:** `show-buffer` and `kill-buffer` requests (two more wire forms for what a
  command does); creating through `switch-to-buffer` with a new name (no id back, no
  initial text, always shown).

## P3-0009 `elements`: one bounded query, and what the heading motions cost now

- **Date:** 2026-11-15
- **Decision:** `(get elements ROOT MATCH ATTRS LIMIT AFTER)`, implemented in
  `core/src/remote.rs`. The walk is an explicit stack over the tree. It stops at `LIMIT`
  items (capped at `ELEMENTS_MAX`, 1000) or after `ELEMENTS_VISIT_MAX` nodes (50,000), and
  answers with a cursor: the last node it visited. A further query rebuilds the stack from
  that node's ancestors, which costs the depth of the node, not the size of the page.
- **Two bounds, because one is not enough.** A limit on items bounds the reply. It does not
  bound the work when few elements match: a page of 120,000 nodes with 400 headings would
  be walked whole in one query on the core's thread. The visit bound makes that three or
  four queries (`a_page_of_a_hundred_thousand_nodes_is_answered_in_bounded_slices` counts
  the nodes walked per query with `take_work`).
- **The text position** is where the first leaf below the element starts in the buffer's
  projection, found by walking down from the element (charged to the visit bound). It is
  `()` for an element with no text in that buffer. The end is not reported: it would need
  the whole subtree.
- **The cursor is a node id.** If the page changes between two queries the node may be
  gone (`unknown-node`) and the caller starts over. An offset would not notice and would
  skip or repeat elements.
- **The heading motions** (`lisp/init/page-commands.rkt`) ask for the elements with the
  role `heading` once, pick by text position, move the cursor and, on a live web page, run
  `web-focus` for the node, which replaces setting the attribute `edom-do` (the convention
  WV-0012 called not a good one; `set-attr` still honours it). Measured by
  `the_heading_motion_costs_four_requests_where_the_walk_cost_hundreds`
  (`tests/integration/tests/protocol3.rs`), real runtime, a live page of 683 mirrored nodes
  in 40 sections, one press of the key:

  | | Requests to the core |
  |---|---:|
  | walking the nodes (version 2, kept as `tests/integration/fixtures/heading-walk.rkt`) | 265 |
  | `elements` query (version 3) | 4 |

  The four are the query, the heading's authority (is this a live page?), the batch that
  moves the cursor, and `run-command web-focus`. Each is one round trip. The walk's number
  grows with the page (it visits every element outside paragraphs and lists); the query's
  does not, until a page passes 50,000 nodes or 1000 headings.
- **Also built on it:** `page-outline` (`C-c o` on a page) puts the headings into a new
  buffer, the example WV-0012 could not write.
- **Alternatives:** return whole subtrees as nested data (unbounded, and most of it
  unwanted); a selector language (the roles are what keymaps and commands already speak);
  report each element's authority too (it would save one of the four requests, for one
  caller).

## P3-0010 The Lisp surface

- **Date:** 2026-11-15
- **Decision:** `lisp/runtime/api.rkt` gains `run-command`, `command-buffer`,
  `create-buffer`, `buffer-list`, `buffer-name`, `switch-to-buffer`, `kill-buffer`,
  `node-elements`, `elements-by-role`, `elements-by-tag` and the `element-info` record,
  behind a new `core-backend` beside the buffer and tree backends. The control Lisp exports
  them (`run-command` there also takes a command value). elisp-lite gets `edom-run-command`,
  `edom-create-buffer`, `edom-buffer-list`, `edom-switch-to-buffer`, `edom-kill-buffer`,
  `edom-elements-by-role` and `edom-elements-by-tag`.
- **Why `edom-` in elisp-lite.** `generate-new-buffer`, `switch-to-buffer` and `buffer-list`
  are documented Elisp functions on buffer objects, and elisp-lite already implements some
  of them over its own temporary buffers (dash.el and s.el use them). Giving those names a
  different meaning would break the rule that Elisp compatibility follows the manual.
- **`command-buffer`.** A command that shows a buffer wants its next `run-command` to act
  there. The runtime remembers the buffer the command last showed with `create-buffer` or
  `switch-to-buffer` and names it by default. It cannot know about commands that change the
  buffer on their own (`next-buffer`); after those the caller passes `#:buffer`. The
  command's own edits always go to the buffer it was invoked in.
- **Around a `run-command`** the runtime sends the command's queued edits first and waits
  for them, forgets the point and length it was tracking, and takes the buffer's revision
  from the reply as the base of its next batch, so the staleness check of version 2 still
  holds across the inner command.
- **Alternatives:** make `call-interactively` fall through to the core for a symbol with no
  Elisp definition (plausible, not done: it changes an error into an effect).

## P3-0011 Not built, not verified

- **Date:** 2026-11-15
- **Not built:** `run-command` outside an invoke (init files and hook handlers have no
  effect class to be held to, and no undo step to join); running a command in a buffer that
  is not current; a query for the current buffer; `elements` backwards or from a text
  position; holding `ops` to effect classes.
- **Not verified in a window:** the heading motions and the outline on a page in the real
  web view (`just test-web` opens a window and was not run). The integration tests play the
  web view's part and check the script the editor asks it to run.
- **The project brief still says** the protocol is at version 2; that file was not to be edited
  in this work.
