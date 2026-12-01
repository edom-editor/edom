# Bookmarks

The bookmarks' own decisions are 0024, 0025, 0031 and 0034 in `../decisions.md` and
WV-0055 (the floccus sync) in `webview.md`; entries here are about the package.

## BM-0001 Bookmarks are the `bookmarks` package

*Revised by decisions 0133 and 0138: the package is `bookmark` (bookmark.el's name) and
the setting `file` is `default-file` (`bookmark-default-file`); the file's head stays
`edom-bookmarks`.*

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan, step 4: `core/src/bookmarks/` (6,400 lines: the list
  buffer and its text editing, imports from Zen, Firefox and Emacs, the HTML export, the
  floccus sync) leaves the core. The core called it from the URL location parser
  (keywords), the URL prompt (bookmarked pages as candidates), the picker's preview (a
  file's bookmark at its line), background polling (imports, sync), evil's leader keys, and
  the shell (the bookmark file, the Keychain for the sync's secrets).
- **Decision:** `packages/bookmark` (crate `edom-bookmark`, package `bookmarks`, enabled
  by default), its `impl Editor` blocks as extension traits (`edom_bookmark::prelude`), its
  state as package state; its tests moved to `packages/bookmark/tests`. Every command name,
  key, docstring and layer is unchanged; `s-d` is the owner's key for `bookmark-set` and
  still names it; `SPC RET`, `SPC b m`, `SPC b M` are bound by the package when evil
  installs its layers.
- **Hooks** (the core no longer calls bookmarks by name):
  - `UrlKeywords`: the keywords that name URLs as the first word typed at `browse-url` and
    the URL prompt (`Editor::url_keywords`). The expansion itself (`keyword_url`: `%s`
    encoded, `%S` as typed) stays in the core with the location parser that uses it.
  - `UrlCandidates`: the bookmarked pages the URL prompt offers (`Editor::url_candidates`).
    With the package disabled the prompt has no bookmark candidates and no keyword works;
    history, open pages and the typed URL are as before.
  - `PreviewPlace`: where a candidate of a prompt's category goes, for the picker's preview
    (`Editor::preview_place`; the package answers for `Category::Bookmarks`).
  - The existing `Poll` (imports and sync) and `EvilInstalled` (leader keys).
- **"Bookmark this page"** needs no hook: nothing in the core sets a bookmark; the web
  layers' keys (`s-d`, the owner's) name the command `bookmark-set`, which reads the page
  through the package API as before. Disabled, the key says the command is not defined.
- **The bookmark file is a setting, `file`** (a path, unset by default: in memory until edom
  quits). The shell sets it with `package_set` beside the session, as it sets jinx's words
  file, so the file is read again when the package is enabled again. The file's format
  (version 3) and the sync's state file are untouched: the code that reads and writes them
  moved unchanged, with the s-expression helpers it used from the core's session file
  copied into `src/sexp.rs`. Tests use their own files in a `MemFs` and never the owner's
  `~/Library/Application Support/edom`.
- **The owner's secrets are a service of the core** (`Editor::set_secrets`, `secrets`): the
  shell gives the Keychain at startup, as before, and the sync reads it when it starts;
  the store was the bookmarks' field, so it would have been lost on disable.
- **What the package does not keep across disable and enable:** the sync's configuration
  (`set-bookmark-sync` from the owner's init): enabling again needs `reload-init` or the
  command, as a sync stopped by hand does. *Kept since BM-0002.*
- **Principal:** `bookmarks`, as in `list-grants` before; its program `sqlite3` is in its
  manifest instead of the core's defaults.
- **Changed for packages:** `PACKAGE_API_VERSION` 5; the facade has `keyword_url`,
  `Category`, `PRIVATE_PROFILE`, `WEB_NORMAL_LAYER`, `net::{Answer, Exchange,
  secure_or_loopback}`, a `secrets` module, and the editor methods `browse_in_profile`,
  `forget_buffer_undo` (new: an emptied undo history for a buffer a package rewrites whole),
  `other_window_for_display`, `page`, `query`, `secrets`, `web_extension_page`,
  `web_profile`; `Prompt::category` and `preview`, `NetAccess::exchange_as` and
  `Editor::other_window_for_display` are `pub`. `roxmltree`, `base64` and `aes-gcm` moved
  from the core's dependencies to the package's.
- **Alternatives:** keeping the URL prompt's candidates as a list the core holds and the
  package fills (state in the core for one package); the bookmark file as a method the
  shell calls (lost on disable and enable, like the sync's configuration).

## BM-0002 The sync's configuration is the package's setting `sync`

- **Date:** 2026-11-18
- **Context:** BM-0001 left the sync's configuration in the package's state, which the core
  drops when the package is disabled; enabling the package again left the sync off until
  `reload-init` ran the init's `set-bookmark-sync` again. Settings, on the other hand, are
  kept by the core while a package is disabled and handed back by `package_enable`.
- **Decision:** the package declares a second setting, `sync` (a string, unset by default),
  after `file`, so that enabling reads the bookmarks before the first sync. Its value is
  the arguments of `set-bookmark-sync` as an s-expression list of strings, e.g. `("https://
  dav.example/dav/" "me" "" "edom/new" "5" "encrypted")`, the empty ones at the end left
  out. `set-bookmark-sync` checks its arguments as before and then sets the setting
  (`package_set`), whose handler starts the sync; `"off"` unsets it, which stops it. A
  refused configuration leaves the setting as it was. The setting can also be given with
  `package-set` and is listed by `list-packages`. `Editor::set_bookmark_sync` itself, which
  tests call, does not touch the setting.
- **Not kept:** the sync's debounce (a test's knob) and what a running sync was doing; the
  base is in the state file beside the bookmark file, read again. The password and the
  passphrase are the core's secrets and were never lost.
- **Alternatives:** a list kind of setting in the core (a change of the package API for one
  user); state that the core does not drop on disable (no such thing, by design: disabling
  takes everything back); one setting per argument (six restarts of the sync per change).
- **Amended 2026-11-18 (decision 0054):** the one packed setting became six typed ones,
  `sync-url`, `sync-user`, `sync-file`, `sync-folder`, `sync-interval` (minutes, 15) and
  `sync-encrypted`, set with `setopt`; `set-bookmark-sync` is gone. A change starts the sync
  again only when the configuration they make differs from the running one, and a worker
  started costs a thread, not a sync (the sync itself waits for the editor's poll), so
  setting them one by one is cheap; an init file sets `sync-url` last. A value that makes
  a configuration the sync refuses (`http:`, a file starting with `/`, 0 minutes) is
  refused and the old one kept.
- **Test:** `the_sync_is_kept_across_disabling_and_enabling_the_package`
  (`packages/bookmark/tests/bookmark_sync.rs`).

## BM-0003 The sync deletes only after both sides were read

- **Date:** 2026-11-21
- **Context:** the second spec pass found four ways a sync could delete bookmarks on one
  side without having read the other: an unread bookmark file synced as an empty list
  (D4), a base kept across a change of bookmark file (D5), an outcome of a replaced
  configuration applied (D6), and a `404` taken for an empty file while a base exists (D7).
  A merge with a base reads "gone here, same there" as a deletion, so any of these deletes
  every synced bookmark.
- **Decision:** a sync starts only when the bookmark file was read (`keep_file` false); the
  due sync is skipped and said, and `bookmark-sync` refuses. Changing the bookmark file drops
  the in-memory base. Every job carries the generation of the configuration and bookmark
  file it was started under, and its outcome is applied only if both are still in force.
  When an outcome is dropped (or refused as too large, R38) after its thread wrote the base
  beside the bookmark file, the next sync does not read that base and runs as a first sync,
  which adds both ways and deletes nothing. With a base, a `404` fails the sync and names the
  state file to delete to start over; with encryption on and a base, a plain file is
  refused; without a base it is taken and written back encrypted.
- **Alternatives:** applying an old outcome when only the interval or folder changed
  (simpler, but the spec's R47 drops them all, and a first sync after a drop costs only a
  merge); deleting the state file on a drop (loses the base for nothing when the server is
  the same and the in-memory base still holds).
- **Tests:** `a_bookmark_file_that_was_not_read_is_not_synced`,
  `another_bookmark_file_is_not_merged_against_the_old_files_base`,
  `a_replaced_configurations_outcome_is_not_applied`,
  `a_file_gone_from_the_server_deletes_nothing_here`,
  `a_plain_file_in_place_of_an_encrypted_one_is_refused`,
  `a_sync_past_the_files_limit_is_refused_whole` (`packages/bookmark/tests/bookmark_sync.rs`).

## BM-0004 An unreadable bookmark file is refused while running, kept at enable

- **Date:** 2026-11-21
- **Context:** `bookmark-default-file` naming an unreadable file set `keep_file` before the
  core refused the value, so the setting went back to the old file but nothing was written
  for the rest of the session; at enable the same refusal disabled the whole package (D2).
- **Decision:** while the package runs, a file that cannot be read refuses the value and
  leaves the package's state exactly as it was. Handed over at enable (the first file read
  since enabling), it is accepted: the package enables, the error is said once, the file is
  not written over and new bookmarks last until edom quits. A change whose written text
  would pass the 4 MiB read limit is refused and the list put back to what was last read or
  written, so edom never writes a file it would refuse to read.
- **Alternatives:** refusing at enable too (the package's other parts, the list and the
  keys, would be lost for one bad file); writing the oversized file anyway (refused at the
  next start, R2, and with an old base the next sync would delete everything).
- **Tests:** `an_unreadable_file_leaves_a_state_that_writes_or_says_it_does_not`,
  `a_change_past_the_files_limit_is_refused` (`packages/bookmark/tests/bookmarks.rs`).

## BM-0005 The sync's base is the editor's to write

- **Date:** 2026-11-22
- **Context:** the sync's thread wrote the state file as soon as its `PUT` was done, before
  the editor applied the outcome; outcomes dropped, refused, cut short by a quit or a
  disable, or whose bookmark-file write failed left a base on disk holding what the file
  never got, and the next start deleted the server's additions (D17). The state did not
  name its bookmark file (D18), and a missing file read as an empty list (D19).
- **Decision:** the thread only reads the state; the editor writes it after the apply,
  and only when the last write of the bookmark file succeeded (`file_behind`). An older
  base is always safe, so nothing needs to be written when an outcome is not applied, and
  the in-memory `forget_base` guard is gone. The state carries `"file"`; a state without it
  is taken as the base of the file beside it. A sync whose bookmark file is missing while
  the base holds entries fails with R60's message.
- **Alternatives:** keeping the thread's write and recording "not applied" on disk (a second
  file to keep in step); a state file per bookmark file (the directory's file name changes,
  and an old base would linger).

## BM-0006 A deletion flag is the bookmark as flagged

- **Date:** 2026-11-22
- **Context:** flags were names, so a bookmark that took a flagged one's name (a rename over
  it, a sync's replacement) was deleted by `x` (D24).
- **Decision:** a flag holds the whole bookmark as it was flagged; it follows the owner's
  rename and change, and any other change to the bookmark drops it. `bookmarks_flagged` now
  returns the names as a `Vec<String>`.
- **Alternatives:** ids for bookmarks (a file format change for one rule).
