# Web pages

Written from the code as of 2026-11-21: `core/src/web.rs`, `core/src/web/` (`edom.js`,
`ask.rs`, `bar.rs`, `certs.rs`, `download.rs`, `extensions.rs`, `field_edit.rs`,
`seal.rs`), `core/src/web_profile.rs`, `core/src/history/`, `core/src/blocker/`, the web
parts of `core/src/browse.rs`, `engine/src/html.rs`, `shell/src/web.rs`,
`shell/src/cookies.rs`, and the behaviour of `webview/src/` (`lib.rs`, `jar.rs`,
`sitedata.rs`, `guard.rs`, the key monitor, downloads and quarantine in `mac.rs`).
Decisions: WV-0001 to WV-0063, WV-0065, WV-0071, BR-0001 to BR-0014, BL-0001 to BL-0008, SEC-0054,
SEC-0066, SEC-0076, SEC-0087, SEC-0100, SEC-0101, SEC-0102
(`docs/design/decisions/`).

## 1. Scope

This part covers:

- Page buffers whose page a host's web view (WKWebView on macOS) shows: the two queues
  between the core and the host (`WebCommand`, `WebEvent`), and the navigation policy every
  navigation of a view passes.
- The page script (`core/src/web/edom.js`) and the mirror of the page into the tree: what
  is mirrored, element ids, snapshots, patches and resyncs.
- Who has the keyboard on a page: normal, insert and passthrough, ESC (WV-0062), the host's
  key monitor (WV-0003, WV-0063), hints, find, scrolling, zoom, the page's selection, the
  Edit menu keys.
- Windows a page opens, links opened in a buffer of their own, HTTPS first and the browser
  bar's data.
- Browsing history and the URL prompt; what the bookmarks package gives the core.
- Profiles, cookies and site data, as behaviour.
- Downloads, dialogs and permissions, pinned certificates of local hosts.
- The content blocker: lists, fetching, conversion, rule lists, the allowlist.
- Safari web extensions: what is supported.
- The reader, editing a field in a buffer, and `view-html`.

The browser's security as a whole (what WebKit gives an embedder, what it leaves to edom,
and the rules that close what edom's additions open) is `spec/web/browser-security.md`.

It does not cover:

- PDF buffers and the PDF view (`spec/web/pdf.md`). Only the capture of a page's next PDF
  is here.
- The editor's own fetching and rendering of pages without a web host (BR-0001 to BR-0014),
  beyond `view-html` and the reader, which use it. Drawing pages and the mode line is
  `spec/engine/rendering.md` and `spec/engine/faces-themes.md`.
- Where a web surface is placed in a window (WV-0013, WV-0023): the engine's.
- The network and file-system choke points (`crate::net`, `crate::fs`), the key table and
  evil in general.

## 2. Terms

- **Host**: the front end that shows pages in web views; it says so with
  `Editor::set_web_host(true)`. The macOS shell is one. Tests play the host.
- **Web page**, **page buffer of the host**: a buffer `b` for which
  `Editor::is_web_page(b)` holds. Its `Page::is_web()` is true and its major mode is
  `xwidget-webkit-mode` (`WEB_MODE`).
- **View**: the host's web view of one web page. Its id is the buffer's id (`ViewId` equals
  `BufferId`), except a popup's view before it is adopted (ids from `1 << 48`) and the
  extension popup (`EXTENSION_POPUP_VIEW = 1 << 47`).
- **Script**: `USER_SCRIPT`, the text of `core/src/web/edom.js`, which the host injects into
  every main frame at document start in a content world of its own. Its object is
  `window.__edom` in that world.
- **Document name** (`DOC`): a string the script makes for each document it runs in:
  `<milliseconds since 1970>-<random integer below 10^9>`. A document brought back from
  the view's page cache (`pageshow` with `persisted`) gets a new name.
- **Page id**: a positive integer the script gives an element, unique within one run of the
  script, kept by the element for as long as it lives (a `WeakMap`).
- **Mirror**: the nodes, with authority `Mirrored`, under a web page's `document` element
  that stand for the page's elements. Each mirrored element has the attribute `edom-id`
  (`WEB_ID_ATTR`) whose value is its page id in decimal.
- **Snapshot**, **patch**: the two kinds of message that carry the mirror (R25).
- **Has the keyboard**: see R56.
- **Kept keys**: the first chords of the bindings of the layer the page leaves to edom
  (R58).
- **Profile**: one of `WEB_PROFILES` = `default`, `private`. Pages of different profiles
  share no cookies, storage or cache. The `private` pages of one run share one store,
  cookies included, forgotten when edom quits (spec/web/browser-security.md#R28):
  `browse-url-in-profile`'s docstring and `web-page-info` of a private page say so.
- **Site** (blocker): a URL's host, lower case, without one leading `www.`.
- **Local host**: a host `crate::net::is_local_host` holds for: `localhost` and
  `*.localhost`, names of one label, `*.local`, `*.home.arpa`, `*.internal`, `*.ts.net`,
  loopback, RFC 1918, link-local and Tailscale CGNAT addresses (and their IPv6
  counterparts).
- Times: "editor's clock" is `Editor::now()` (seconds, wall time UTC, injectable in tests);
  "monotonic" is the editor's monotonic clock; the script's times are the page's
  `performance.now()` in milliseconds.

## 3. Interface

### Commands

Layers: `web` (any state), `web/normal` (evil normal), `web/visual` (evil visual),
`web/emacs` (evil off, page does not have the keyboard), `web/insert` (page has the
keyboard), `web/passthrough` (page has every key), `web-hint` (while hints are shown), all
at precedence `NODE_PRECEDENCE + 10`, `web-hint` at `NODE_PRECEDENCE + 20`. The layer
`xwidget-webkit-mode-map` is an alias of `web`. The `page`, `page/normal`, `page/emacs`
layers are those of every page buffer (`crate::focus`).

| Command | Effect | Keys by default |
|---|---|---|
| `web-pass-key` | external | every key unbound in `web/insert` or `web/passthrough` while the page has the keyboard |
| `web-insert` | external | `i` (normal) |
| `web-passthrough` | external | `I` (normal), `C-c C-a` (emacs) |
| `web-focus-field` | external | `g i` (normal), `C-c C-e` (emacs) |
| `web-normal` | external | `ESC` (insert), `S-ESC` (passthrough) |
| `web-escape` | external | `ESC` (normal) |
| `web-scroll-down` / `-up` | local | `j` / `k` (normal), `C-n` / `C-p` (emacs) |
| `web-scroll-half-down` / `-up` | local | `d`, `C-d` / `u`, `C-u` (normal) |
| `web-scroll-page-down` / `-up` | local | `C-f` / `C-b` (normal) |
| `web-scroll-top` / `-bottom` | local | `g g` / `G` (normal), `M-<` / `M->` (emacs) |
| `web-zoom-in` | local | `+`, `s-=` (normal); `s-=` (insert, emacs) |
| `web-zoom-out` | local | `-`, `s--` (normal); `s--` (insert, emacs) |
| `web-zoom-reset` | local | `=`, `s-0` (normal); `s-0` (insert, emacs) |
| `web-reader` | local | `g r` (normal), `C-c C-r` (emacs) |
| `web-visual` / `web-visual-line` | local | `v` / `V` (normal); `V` (visual) |
| `web-select-*` (right, left, next-line, previous-line, forward-word, backward-word, line-start, line-end, forward-sentence, backward-sentence, to-end, to-start) | local | `l h j k`, `w e`, `b`, `0 ^`, `$`, `)`, `(`, `G`, `g g` (visual) |
| `web-forward-paragraph` / `web-backward-paragraph` | local | `}` / `{` (normal) |
| `web-select-forward-paragraph` / `-backward-paragraph` | local | `}` / `{` (visual) |
| `web-select-exchange` | local | `o` (visual) |
| `web-select-yank` | local | `y`, `s-x` (visual) |
| `web-visual-end` | local | `ESC`, `v`, `C-g` (visual) |
| `web-find` / `web-find-backward` | local | `/` / `?` (normal), `C-s` / `C-r` (emacs) |
| `web-find-next` / `web-find-previous` | local | `n` / `N` (normal) |
| `web-hint` | local | `f` (normal), `C-c C-f` (emacs) |
| `web-hint-new-buffer` | local | `F` (normal), `C-c C-o` (emacs) |
| `web-mark` | local | `m` (normal), `C-c C-v` (emacs) |
| `web-hint-key` | external | `a`..`z` (web-hint) |
| `web-hint-cancel` | local | `ESC`, `C-g` (web-hint) |
| `web-copy`, `web-select-all` | local | `s-c`, `s-a` (web, insert) |
| `web-cut` | external | `s-x` (insert) |
| `web-paste` | external | `s-v`, `s-y` (web, insert); `p`, `P` (normal) |
| `web-copy-url` | local | `y y` (normal), `C-c C-w` (emacs) |
| `web-yank-text` | local | `y t` (normal), `C-c C-t` (emacs) |
| `web-click`, `web-focus`, `web-set-value` | external | none (Lisp; node id argument) |
| `web-page-info` | pure | `g l` (page/normal), `C-c C-l` (page/emacs) |
| `web-edit-field` | local | `C-g` (insert) |
| `web-edit-field-commit` | external | `C-c C-c` (web-field-edit), `Z Z` (web-field-edit/normal) |
| `web-edit-field-abort` | local | `C-c C-k`, `Z Q` (same layers) |
| `web-save-next-pdf` | external | none |
| `web-pdf-open` | external | `g P` (normal), `C-c C-d` (emacs) |
| `web-permissions`, `web-revoke-permission` | local | none |
| `browse-url-in-profile`, `web-switch-profile`, `web-clear-site-data`, `web-clear-profile`, `web-set-profile-saved` | external | none |
| `web-site-data` | local | none |
| `browse-history` | external | none |
| `history-delete-entry`, `clear-history`, `set-history`, `set-history-keep-searches` | local | `C-. d` in `history-picker` for the first |
| `blocker-mode` | external (mode) | `C-c C-b m` (emacs) |
| `blocker-toggle-site` | external | `g b` (normal), `C-c C-b t` (emacs) |
| `blocker-update` | external | `C-c C-b u` (emacs) |
| `blocker-status` | local | `g B` (normal), `C-c C-b s` (emacs) |
| `blocker-set-lists` | external | none |
| `web-extensions`, `web-extension-disable` | local | none |
| `web-extension-enable`, `web-extension-private`, `web-extension-allow-site` | external | none |
| `web-extension-popup` | local | `g p` (normal), `C-c C-p` (emacs) |
| `web-extension-popup-close` | local | `ESC`, `C-g` (web-extension-popup) |
| `view-html` | external | none |

`web/insert` also binds, when the commands exist: `M-x` (`execute-extended-command`),
`s-r` and `<f5>` (`browse-reload`), `s-R` (`browse-reload-from-origin`). The general page
commands `browse-back` (`H`, `C-o`, `l` emacs, `M-<left>`), `browse-forward` (`L`, `r`
emacs, `M-<right>`), `browse-reload` (`R`, `g` emacs, `s-r`, `<f5>`),
`browse-reload-from-origin` (`s-R`), `browse-stop`, `next-link`, `follow-link` act on web
pages through the host (R7).

### Settings

| Setting | Type | Default | Who sets it |
|---|---|---|---|
| `history` | bool | `t` | anyone (`setopt`, `set-history`) |
| `history-keep-searches` | bool | `nil` | anyone (`setopt`, `set-history-keep-searches`) |

### Rust API (`edom_core`, re-exported by the engine)

- Host: `set_web_host`, `web_host`, `is_web_page`, `web_pages`, `take_web_commands`,
  `web_event`, `web_navigation(buffer, url, main_frame, new_window) -> bool`,
  `web_link_in_new_buffer`, `web_popup(opener, url) -> Option<BufferId>`, `web_opener`,
  `web_question`, `web_rule_list_event`, `blocker_applies`, `web_site_data`,
  `web_site_data_cleared`, `set_key_releases`, `key_released`, `keys_released`,
  `web_extensions_found`, `web_extension_event`.
- Keys: `web_keys_owner`, `web_kept_keys`, `web_passthrough`, `web_key_goes_to_page`,
  `web_focus_kept`, `web_hints`, `web_hinting`.
- Mirror: `web_node(buffer, id)`, `web_element(node)`, `web_click`, `web_focus_node`,
  `web_set_value`, `web_mirror_stats`, `web_last_error`, `web_script_report`.
- Pages: `web_zoom`, `web_reader_html`, `page_security`, `web_certificates`,
  `page_progress`, `page_can_go`, `web_https_seen`, `blocker_mode_line`.
- Profiles: `web_profile`, `web_profile_saved`, `set_web_profile_saved`,
  `set_web_site_data_kept`, `web_site_data_kept`, `browse_in_profile`,
  `browse_in_new_buffer`, `web_switch_profile`, `web_list_site_data`,
  `web_clear_site_data`, `web_profile_script(profile)`.
- History: `set_history_file`, `history_file`, `history_flush`, `history_entries`,
  `history_entry`, `history_enabled`, `set_history_enabled`, `history_keep_searches`,
  `set_history_keep_searches`, `set_history_max`, `history_url`, `history_record`,
  `history_delete`, `history_clear`, `frecency(visits, last_visit, now)`.
- Downloads: `set_downloads_dir`, `downloads_dir`, `web_capture_pdf`,
  `web_capture_pdf_cancel`, `web_capturing_pdf`, `web_capturing_pages`, `web_pdf_arrived`.
- Blocker: `set_blocker_dir`, `blocker_enabled`, `set_blocker_enabled`, `blocker_lists`,
  `set_blocker_lists`, `set_blocker_max_age`, `set_blocker_rules_per_list`,
  `blocker_allowed`, `set_blocker_allowed`, `blocker_allows`, `blocker_refresh`,
  `blocker_status`, `blocker_report`; `blocker::convert(sources, rules_per_list)`.
- Files: `set_web_permissions_file`, `set_web_extensions_file`,
  `set_web_certificates_file`, `set_web_https_hosts_file`, `web_files_wait_for_seal`, the
  trait `FileSeal`.
- Constants: `USER_SCRIPT`, `WEB_*_LAYER`, `WEB_PASS_KEY`, `WEB_ID_ATTR` (`edom-id`),
  `WEB_DO_ATTR` (`edom-do`), `WEB_ZOOM_MIN` = 30, `WEB_ZOOM_MAX` = 500,
  `MIRROR_MAX_NODES` = 20 000 (items, R140), `MIRROR_MAX_MESSAGE` = 8 MiB (bytes of UTF-8), `HISTORY_MAX` = 10 000,
  `URL_PROMPT_LIMIT` = 200, `DEFAULT_BLOCKER_LISTS`, `BLOCKER_MAX_AGE` = 4 days,
  `WEBKIT_MAX_RULES` = 150 000, `DEFAULT_RULES_PER_LIST` = 50 000,
  `WEB_QUESTIONS_QUEUED` = 3, `WEB_QUESTIONS_PER_WINDOW` = 5, `WEB_QUESTIONS_WINDOW` =
  10 s, `DOWNLOAD_NAME_BYTES` = 240.

### Services packages provide

- `url-keywords` (`fn(&Editor) -> Vec<(keyword, URL)>`): keywords for the first word typed
  at a URL prompt. Every provider's are gathered, in package order.
- `url-candidates` (`fn(&Editor) -> Vec<(name, URL, Option<title>)>`): pages the URL prompt
  offers. Every provider's are gathered. The bookmarks package (BM-0001) provides both.

### The page script's interface (`window.__edom`, in the script's world)

`resync()`, `report()`, `hints(linksOnly)`, `hintTyped(typed)`, `clearHints()`,
`scrollLines(lines, rows)`, `scrollScreens(screens)`, `scrollTo(end)`, `setGlide(on)`,
`visual(linewise)`, `marks()`, `markChosen(id, mode)`, `select(direction, unit, count)`,
`paragraph(forward, count, extend)`, `selectSwap()`, `selectYank()`, `selectEnd()`,
`activate(id)`, `focus(id)`, `focusFirstField()`, `remove(id)`, `setValue(id, value)`,
`editField()`, `writeField(id, text)`, `paste(text)`, `type(text)`, `enter()`, `blur()`.
The core calls them only as `window.__edom && __edom.NAME(ARGS)` in a `WebCommand::Eval`.

## 4. Behaviour

### Page buffers and the host

- **R1.** Without a host (`web_host()` false, the default) every page is fetched and
  rendered by the editor. With one, `browse-url` (and every way of opening a location) of
  an `http:` or `https:` URL makes a web page (`web_shows(url)`); `file:` and other
  locations are still rendered by the editor.
- **R2.** `web_open(buffer, url)` first asks the network choke point
  (`broker.net().allows(url)`) and fails with `page-error` and its message if refused.
  Otherwise it makes `buffer` a web page, gives it the major mode `xwidget-webkit-mode`,
  marks the page loading `url`, pushes `WebCommand::Open { buffer, url, profile }` with the
  buffer's profile, and says `Loading <url>...`.
- **R3.** `take_web_commands` returns, in the order issued, every `WebCommand` since the
  last call, and empties the queue. Before taking, it brings the extension controllers'
  view of tabs up to date (R133).
- **R4.** Killing a web page's buffer pushes `WebCommand::Close { buffer }`, forgets its
  field edits and PDF capture, tells the mirror thread to forget the page, and ends hints
  if they were for it.
- **R5.** `WebEvent::State` (phase, URL, title, loading, history, index) updates the page:
  - The view's history replaces the page's history (URLs that do not parse are dropped);
    `index` is clamped to the history's last entry. The view's history is the history
    (WV-0005).
  - The page's URL becomes the reported URL, except during `Started` of a page that has
    already loaded once (the view still reports the old page then).
  - `loading` true with a URL marks that URL loading; false clears loading.
  - `Committed`: the page is loaded, its title is cleared, a visit is recorded in the
    history (R82), the keyboard is taken back from the page (R61), hints end without
    clearing, and the buffer is renamed to the URL.
  - `Finished` says `Loaded <url>`.
  - Every phase but `Started` then sets the title (R6).
- **R6.** A title names the buffer after `unicode::shown_name(title, 200)` (format and
  control characters removed, at most 200 characters). An empty result, or the same title
  again, changes nothing. A new title is also given to the page's history entry (R82).
- **R7.** `browse-back` and `browse-forward` on a web page ask the view to move
  (`web_go(target)`): the steps are `target - view_at`, counted from the entry the view last
  reported, and `WebCommand::Go { steps }` is sent only if they are not 0. Until the view
  reports `Committed` or `Finished`, the page's current entry stays `target`, so a second
  `H` typed before the view arrives counts from where the first was going.
- **R8.** `WebEvent::Failed` without an HTTPS-first fallback (R12) clears loading and the
  pending history move and says `<url> did not load: <message>` (or `The page did not load:
  <message>` without a URL).
- **R9.** `WebEvent::Terminated` clears loading, takes the keyboard back and says `The
  page's process ended; reload the page to start it again`. `WebEvent::Progress(n)` keeps
  `min(n, 1000)` thousandths. `WebEvent::Found(false)` says `Search failed: <text>`, the
  text of the find it answers (R142).
- **R10.** Events about a buffer that is not a web page are ignored. What a page of the
  `private` profile did is not logged in `*Messages*` (decision 0026).

### Navigation

- **R11.** Every navigation of a view (link, script, redirect, back and forward, frames)
  is put to `web_navigation(buffer, url, main_frame, new_window)`, and the host lets it go
  only on `true`. The rules, in order:
  1. A buffer that is not a web page, or a URL that does not parse: `false`.
  2. A main-frame navigation not for a new window goes through HTTPS first (R12) first.
  3. `data:` in the main frame: `false`, saying `Refused a page's navigation to a data:
     URL`. `data:` in a frame: `true` unless `new_window`.
  4. `http:` and `https:`: the network choke point decides; a refusal says its message.
  5. `blob:`: `true`. `about:`: `true`, except that a new-window navigation is let through
     only to `about:blank` (WV-0032).
  6. `webkit-extension:`: `false` for a new window; `true` in a frame; in the main frame
     only in a buffer of that extension's own pages (R134).
  7. Any other scheme: `false`; in the main frame it says `Cannot open <url>: no support
     for <scheme>: URLs`.
- **R12.** HTTPS first (P-03), HTTPS-only (decision 0190). A main-frame navigation to
  `http:` whose host is a domain name, with no explicit port, and not local (`upgradable`)
  is refused and the same URL with `https:` is opened instead (`WebCommand::Open`, or the
  page's own navigation, `spec/web/browser-security#R19`), with the `http:` URL kept as
  the page's fallback. Not upgraded: addresses, local hosts, explicit ports, and hosts in
  the page's profile's set of `http` hosts for this run. A navigation back to the
  fallback's host (the server redirected to `http:`, or the fallback itself) is the host
  having no `https:`: a local host's is added to the `http` hosts and let through; in
  `private` it is refused (`<url> was not loaded: a private page is never loaded over
  http`); anywhere else it is refused and the owner asked as R13 asks, whose yes loads it.
- **R13.** When an `https:` attempt with a fallback fails, whatever the failure (nothing
  answered, TLS, a certificate), loading stops, and: in `private`, or for a host that
  has served this profile over `https:` (R14), nothing more (the message ends with the
  reason); for a local host (one typed without a scheme, R92), the fallback is loaded;
  for any other host the owner is asked in the minibuffer `<host> has no secure
  connection; load it over plain http? (y/n) `, the host in ASCII
  (`spec/web/browser-security#R10`), and only `y` loads the fallback
  (`spec/web/browser-security#R101`). Loading it adds (profile, host) to the `http` hosts
  for the rest of the run and says `<https url> did not load (<message>); loading <http
  url>, which is not secure`; `n` or quitting says `<https url> did not load (<message>);
  not loaded over http`.
- **R14.** Every committed `https:` document records (profile, host lower case); for every
  profile but `private` the set is written to the HTTPS hosts file (§5) when it grows.
- **R15.** `page_security` is `NotSecure` for `http:`; for `https:` it is `Secure` when the
  view reported only secure content and a certificate chain, `Mixed` when it reported
  insecure content, and `Unknown` until it reports (each commit resets it); `Local` for any
  other scheme. `page_progress` is `Some(per_mille)` while loading; `page_can_go` is
  `(at > 0, at + 1 < history.len())`.
- **R16.** A link clicked with Command (`Event::Policy` with `new_buffer`) is not
  navigated: the host refuses it and calls `web_link_in_new_buffer(buffer, url, show)`,
  which has the page open `url` as a window of its own (`spec/web/browser-security#R100`),
  a new page buffer of the page's profile (R93); with `show` (Command-Shift) the new
  buffer is switched to, else the page stays and the message says `Opened in a new
  buffer: <url>`.
- **R17.** A window a page opens (P-04: `target=_blank`, or `window.open` after a click or a
  key; WebKit refuses one without a gesture) gets `web_popup(opener, url)`: a new page
  buffer in the opener's workspace and profile, whose opener is kept, in
  `xwidget-webkit-mode`, switched to, saying `A window of <opener host>: <url>`. A URL that
  does not parse becomes `about:blank`. The opener not being a web page refuses (`None`).
- **R18.** `WebEvent::Closed` (the page ran `window.close()`) switches to the opener if the
  closed page was the main buffer and its opener is still a web page, then removes the
  buffer.

### The page script and the mirror

- **R19.** The script runs once per document (`window.__edom` already set: it does
  nothing). It starts observing on `DOMContentLoaded` (or at once if the document has
  loaded) and posts its messages as strings to the `edom` message handler.
- **R20.** Every message is one s-expression `(KIND DOC ...)`:
  `(snap DOC TRUNCATED ITEM...)`, `(patch DOC (ID ITEM...)...)`, `(meta DOC URL TITLE)`,
  `(focus DOC EDITABLE USER)`, `(field DOC ID KIND LABEL VALUE)`, `(written DOC ID OK)`,
  `(hints DOC (LABEL ID KIND TEXT)...)`, `(sel DOC FOUND TEXT)`, `(error DOC MESSAGE)`,
  `(stats DOC SNAPSHOTS PATCHES ITEMS CHARS MICROSECONDS MAX-MICROSECONDS)`. ITEM is
  `(o ID "name" "attr" "value"...)` to open an element, the symbol `c` to close one, or a
  string for text; the item list is flat. Numbers that are flags are 0 or 1.
- **R21.** What is mirrored, starting at `document.body` (and the open shadow roots of
  elements, in place):
  - Elements in `SKIP` (`script style noscript template head meta link svg canvas video
    audio object embed source track map area datalist param title base`), `input
    type=hidden`, the hint overlay, and elements not visible (`hidden`,
    `aria-hidden="true"`, or `checkVisibility()` false) are left out with what they hold.
  - Elements in `KEEP` (links, buttons, form fields, labels, options, summary, details,
    headings, paragraphs, lists, tables, figures, img, landmarks, sections, forms, hr, br,
    iframe, body, dialog, menu, search) and elements with a `role` other than
    `presentation` or `none` are kept as elements.
  - `div`, `center` and `hgroup` are kept only when text or an inline item is directly
    inside them once wrappers are flattened. Every other element is a wrapper: its
    children stand in its place.
  - A kept element with no content and not in `KEEP` (a role-only element left empty) is
    dropped.
  - `img` holds its `alt` (first 512 UTF-16 code units). `iframe`, `br`, `hr`, `input` and
    `textarea` hold nothing; `select` holds the text of its selected option when values
    may be shown (R23).
  - Text outside `pre` has runs of white space collapsed to one space; a space alone
    between blocks or at the start of one is dropped; adjacent texts are merged. A text
    longer than 8192 UTF-16 code units is cut there and marks the message truncated.
- **R22.** An open item carries the page id and the local name, then these attributes when
  present and not empty, each value cut to 512 UTF-16 code units: `id role aria-label name
  type placeholder alt title for colspan rowspan`. `a` adds `href` (its absolute `href`) and
  `iframe` adds `href` (its `src`), cut to 2048 UTF-16 code units. Form fields add `value`
  (cut to 512) when values may be shown (R23), and `checked`, `disabled`; `button` adds
  `disabled`; `details` adds `open`.
- **R23.** A field's value (and a `select`'s chosen option) is mirrored only if the page is
  not in `private` (where `web_profile_script` sets `__edomOptions.formValues = false`
  before the script runs) and the field is not secret. A field is secret if it is or ever
  was `type=password` in this document, or its `autocomplete` has a token starting `cc-`, or
  `one-time-code`, `new-password`, `current-password`.
- **R24.** A message holds at most 20 000 items (`MAX_NODES`) and 524 288 UTF-16 code units
  of text (`MAX_TEXT`); past either the walk stops and the message is truncated. Items
  here are elements and texts; closes are not counted. The walk stops when one more
  element could pass the bound (an element may bring its alt or option text with it), so
  the bound holds exactly; the core checks it (R140).
- **R140.** The mirror thread drops a snapshot whose items, or a patch whose parts'
  items together, number more than `MIRROR_MAX_NODES` (20 000, counted as R24 counts),
  before decoding it. It is dropped as a message not understood (R33), with the reason
  `a message holds <n> items, more than 20000`.
- **R25.** Sending. A snapshot is sent first, and whenever the body changed as a whole, a
  new `body` or `frameset` appeared, more than 500 visibility checks were due in one flush,
  or a change could not be placed under a mirrored element. Otherwise the outermost changed
  mirrored elements are each sent as one part of a patch; a patch is replaced by a snapshot
  if any part is truncated, does not open with its own element (it is no longer shown), or
  the parts hold more than 4000 items (`PATCH_NODES`).
- **R26.** Changes are seen with a `MutationObserver` on the document (child lists,
  character data, and the attributes `href hidden aria-hidden aria-label role value alt
  disabled open checked placeholder class style type autocomplete`) and with `change`
  events. A change of `class`, `style`, `hidden` or `aria-hidden` makes the element
  out of date only if its visibility changed; at most 500 such elements are looked at per
  flush. Changes inside the hint overlay are ignored.
- **R27.** Pace. At most one flush is pending. A change schedules one after `interval` ms.
  If the page was quiet for at least `2 × interval` since the last flush, `interval`
  returns to 250; otherwise after more than 4 changes in a row it doubles, up to 2000.
- **R28.** `meta` is sent when `location.href` or `document.title` differ from those last
  sent: at every flush, on `hashchange`, after `popstate`, and every 1000 ms. The title is
  cut to 512 UTF-16 code units.
- **R29.** An exception in a flush is caught and reported as `(error DOC "<stack>")`, cut to
  2000 UTF-16 code units.
- **R30.** The core drops, unread, a message longer than 8 MiB (`MIRROR_MAX_MESSAGE`,
  bytes of UTF-8) and counts it in `MirrorStats::dropped`. Every message's length is added
  to `MirrorStats::bytes`.
- **R31.** Messages are parsed and built on one thread, `edom-mirror` (stack 32 MiB),
  started when the first message arrives. It builds snapshots and patches into nodes with
  their final ids and, for a patch, the page's new projection and text. The editor's
  thread applies what it built in `poll_background`.
- **R32.** Decoding items: an element must be `(o ID "name" ("attr" "value")*)` with `ID`
  fitting in `u32`; a `c` with nothing open is an error; elements still open at the end are
  closed. The `edom-id` attribute is always the page id; an `edom-id` among the page's
  attributes is dropped. A snapshot must be one element; a patch part replaces one element
  by one element.
- **R33.** A message that is not understood (not an s-expression, a wrong shape, an
  unknown kind, an `error` message) is dropped: `dropped` grows by one and
  `web_last_error` is its reason (for `error`, `the page's script: <message>`).
- **R34.** A document is older than the mirror's when the number before the first `-` of
  its name is less than that of the mirror's document, or when it is one the mirror was
  of before (R141). Before the first snapshot nothing is older. A snapshot, `meta`, `focus`, `hints` or `sel` of an older document is dropped
  (a snapshot counts in `dropped`); `field` of an older document is taken as `none`.
- **R141.** When a snapshot of another document replaces the mirror, the page remembers
  the document replaced, keeping the last 16. A message of a remembered document is older
  than the mirror's (R34) even when both names carry the same millisecond.
- **R35.** Applying a snapshot attaches its nodes as the buffer's rendered form under its
  `document` element, replacing the mirror; the page-id index is replaced; `snapshots`
  grows, `nodes` and `truncated` are set. If the document differs from the mirror's, point
  goes to 0.
- **R36.** A patch is applied only if: its document is the mirror's; no change in the
  tree's journal since the last mirror update touched a node within the `document`
  element; and every part's target is, by the page-id index, the node the mirror thread
  took it to be, under the same parent. Then each target's subtree is removed and the
  part's fragment grafted at the same index; the page ids of removed nodes leave the index
  (only where the index still pointed at them) and the part's ids enter it; the buffer's
  text becomes the patch's text; `patches` grows.
- **R37.** A patch that does not fit (R36) is dropped (`dropped` grows). If its document is
  the mirror's, the core asks the page for a snapshot with `__edom.resync()`; a patch of
  another document asks nothing. A patch the mirror thread itself cannot place (unknown
  target, the top element, a document it has no description of) is the same.
- **R38.** Mirror updates are not transactions: they are not in the undo log and do not
  mark the buffer modified. The text of a web page is not kept by sessions or the
  workspace.
- **R39.** A document brought back from the page cache gets a new name and sends a
  snapshot (R25), with focus state reset.
- **R40.** `web_node(buffer, id)` is the live node the page-id index has for `id`;
  `web_element(node)` is the web page `node` is in and the nearest `edom-id` at or above it.
- **R41.** A script moving the page without a load (`meta` with a new URL) sets the page's
  URL and title; if the page has loaded and the URL as the history keeps it (R83) changed,
  it is a visit (R82).

### Acting on the page

- **R42.** Everything edom does to a page is a `WebCommand::Eval` of a call of
  `window.__edom` (or another `WebCommand`); nothing waits for an answer. String
  arguments are written by `js_string`: `"` `\` as escapes, `\n`, `\r`, and every
  character below U+0020, U+2028, U+2029 and `<` as `\uXXXX`.
- **R43.** `web-click` (`web_click`) asks `activate(id)` of the element at or above the
  node (argument, or the focused node). `activate` focuses an editable element and reports
  focus; otherwise it focuses without scrolling, dispatches `mousedown` and `mouseup`, and
  calls `click()`, with a link's `target` other than `_self`, `_top` or `_parent` set to
  `_self` for the click and restored after. `web-focus` asks `focus(id)` (a `tabindex=-1`
  is given to an element that cannot otherwise take focus; scrolled into view, nearest).
  `web-set-value` asks `setValue(id, value)`: the value is set through the prototype's
  setter and `input` and `change` are dispatched. A node not in a web page fails with
  `page-error` `Node <id> is not an element of a web page`.
- **R44.** In a batch of operations, `set-attr` of `value` on a mirrored element sets the
  field's value (R43) and of `edom-do` to `click` or `focus` clicks or focuses; neither
  changes the tree. `edom-do` with another value fails with `bad-input`. `remove-node` of a
  mirrored element asks `remove(id)` (the body is never removed). Other attributes are
  ordinary tree edits.
- **R45.** `next-link` and `previous-link` on a web page also focus the link in the page.

### Who has the keyboard

- **R46.** A web page has the keyboard (`web_keys_owner`) when it is the current buffer, no
  prompt is open, no extension popup has the keyboard (R137), and: with evil, evil is in
  insert state; without evil, the page's `typing` flag is set.
- **R47.** The page is given the keyboard by `web-insert`, `web-passthrough`, a focus report
  `(focus DOC 1 1)` while it does not have it (`auto`: it loses it again on `(focus DOC 0
  ...)`), and a hint on a field (R70). Giving it sets `typing`, clears `focus_kept`, and
  with evil current and no prompt sets insert state.
- **R48.** The script reports `user` = 1 when the focus came less than 1000 ms after a
  trusted `mousedown` or `touchstart`, or after the editor asked for a focus (`activate`,
  `focus`, `focusFirstField`). A field the page focused itself (autofocus) does not give it
  the keyboard. A focus report repeats only when it changed or a field has the focus.
- **R49.** While the page has the keyboard, lookup consults only the kept layer:
  `web/passthrough` when passthrough is on, else `web/insert`. A single key that layer does
  not bind resolves to `web-pass-key` in that layer; `describe-key` reports exactly that,
  with precedence `WEB_PRECEDENCE`.
- **R50.** `web_kept_keys` is the first chord of every binding of the kept layer, adjacent
  duplicates removed. `web_key_goes_to_page(chord)` is the owner when: the page has the
  keyboard, no key sequence is pending, the chord is not kept, and the input method does
  not want it. A host with a keyboard asks this for every key press and gives such a key to
  the web view itself.
- **R51.** `web-pass-key` run by the editor (no real key press: a script, a test) composes
  through the input method if it wants the key; otherwise types the key's text with
  `type(text)` (`execCommand('insertText')`, or appended through `setValue` when that
  fails), or for `RET` calls `enter()` (keydown/keyup of Enter, then `requestSubmit` of an
  `input`'s form). Other keys do nothing.
- **R52.** `web-passthrough` gives the keyboard and sets passthrough: every key goes to the
  page but `S-ESC` and what an init file binds in `web/passthrough`; it says `The page has
  every key. S-ESC takes them back.`
- **R53.** ESC in insert state (`web-normal`) first ends a sequence the input method is
  composing, and only that. Otherwise it takes the keyboard back (R61) and sets
  `focus_kept`; it sends nothing to the page (WV-0062).
- **R54.** `web_focus_kept` is the current buffer when its `focus_kept` is set, it does not
  have the keyboard, and no prompt or extension popup has the keyboard. While it is, the
  host keeps the web view first responder and hands every key to the editor without moving
  focus (R59).
- **R55.** ESC in normal state (`web-escape`) sends `WebCommand::Key { ESC }`: the host
  gives the view a press and a release of ESC, whoever has the keyboard. `focus_kept` stays.
- **R56.** `j`, `k` and the other scroll keys that send arrow keys first blur a kept focus
  (`blur()`: the active element is blurred, the selection removed, focus reported) and
  clear `focus_kept`. `web-insert` clears it too.
- **R57.** `web-focus-field` asks `focusFirstField()`: the first `input`, `textarea` or
  contenteditable element that is editable, enabled, not read-only, at least 2 × 2 CSS px
  and visible is focused (a user focus, R48); with none, `(focus DOC 0 1)` is posted.
- **R58.** Defaults of `web/insert` from the core: `ESC` (`web-normal`), `M-x`, `s-r`,
  `<f5>`, `s-R`, `s-c`, `s-x`, `s-v`, `s-y`, `s-a`, `s-=`, `s--`, `s-0`, `C-g`
  (`web-edit-field`). An init file binds more there (decision 0035).
- **R59.** The host's key monitor (`webview/src/mac.rs`) sees every key press and release
  of the window before any view and asks the shell's key gate, a copy of the editor's
  answers refreshed after everything the engine does:
  - no owner and a page keeps its focus: `HostKeepingFocus`;
  - no owner: `Host`;
  - an owner and the chord is `ESC` and kept: `HostKeepingFocus`;
  - an owner and the chord is kept: `Host`;
  - an owner: `View(owner)`.
  `HostKeepingFocus` while a web view is first responder hands the event to the window's
  own view (`keyDown:`/`keyUp:`) and consumes it. For `Host` on a press, the window's own
  view is made first responder whenever anything else is first responder: a web view, a
  PDF view, any native view (WV-0063, so `SPC` reaches the leader after a click into a
  PDF). For `View(v)` on a press, that web view is made first responder if it is not.
  Releases otherwise go where they would. No event is synthesised.
- **R60.** With a host that reports key releases (`set_key_releases(true)`) and no count,
  `j`/`k` (`web-scroll-down`/`-up`) send `KeyScroll { down, pressed: true, repeat }` and
  scroll for as long as the key is held; the release of that key, another key going down,
  or `keys_released` sends `pressed: false`. Without releases, or with a count, they scroll
  by `3 × count` lines (`scrollLines(lines, rows)`, `rows` the selected window's lines).
- **R61.** Taking the keyboard back clears `typing`, `auto` and passthrough; if the page had
  the keyboard, or is not current, and its evil state is insert, its state becomes normal.
  It happens on ESC, on `Committed`, on `Terminated`, and when the view is closed for
  another profile.
- **R62.** A prompt that opens has the keyboard while it is open: the page does not.

### Hints and marks

- **R63.** `web-hint` (clicking), `web-hint-new-buffer` (links) and `web-mark` (lines of
  text) end hints already shown, enable the `web-hint` layer everywhere, and ask the page
  for `hints()`, `hints(true)` or `marks()`. On a buffer that is not a web page they fail
  with `page-error` `Hints are for web pages`.
- **R64.** `hints()` labels at most 400 elements in the viewport matching the clickable
  selector (links with `href`, buttons, inputs not hidden, `select`, `textarea`, `summary`,
  the roles `button link tab menuitem checkbox option radio switch`, `[onclick]`,
  contenteditable, `[tabindex]` not `-1`); `hints(true)` labels `a[href]` only. An element
  is left out if its box is under 2 CSS px in either dimension, outside the viewport, not
  visible (including `visibility` and opacity), or disabled.
- **R65.** Labels are drawn from `asdfghjkl`, all of the smallest length `L` with
  `9^L ≥ count`; label `i` is `i` in base 9 with `L` digits. A hint's kind is `link` for
  `a`, `field` for an editable element, else `button`. Its text is a link's absolute href
  (at most 4096 UTF-16 code units), else `aria-label`, the inner text (never for `input`,
  `textarea`, `select`), `placeholder`, `name`, `title` or the tag name, white space
  collapsed, at most 200 UTF-16 code units.
- **R66.** No hints: hints end and the message is `Nothing to follow in view`, `No link in
  view` or `No text in view`. Hints that arrive when no one waits for them are cleared.
- **R67.** `web-hint-key` appends the key's text, lower-cased, to what was typed. A label
  equal to it is chosen. When no label starts with it, hints end saying `No hint <typed>`.
  Otherwise `hintTyped(typed)` hides the others and the message is `Hint: <typed>`.
- **R68.** `web-hint-cancel` ends hints, clears the labels and says `Quit`. A new document
  ends hints (R5).
- **R69.** A chosen clicking hint clears the labels and activates the element (R43),
  saying `Following <text>`, `In the field <text>` or `Pressed <text>`.
- **R70.** A field activated by a hint gets the keyboard through the focus report (R47).
- **R71.** A chosen link hint (`F`) opens its text (the href) in a new page buffer of the
  page's profile, the page staying shown (R93), as the page's window
  (`spec/web/browser-security#R100`).
- **R72.** A chosen mark asks `markChosen(id, mode)`, mode 0 (just the cursor), 1 (then
  characterwise visual) or 2 (then linewise visual), and for 1 and 2 sets evil's visual
  state; it says `Cursor at: <text>`.

### Find, scrolling, zoom, selection, copying

- **R73.** `web-find` and `web-find-backward` with a non-empty string send
  `WebCommand::Find { text, backwards }` (WebKit's own find, not the projection) and keep
  the text; an empty string does nothing; without an argument they prompt `Find in page: `
  or `Find in page backward: `. `web-find-next`/`-previous` repeat the last text, failing
  with `page-error` `Nothing has been searched for in a page yet`.
- **R142.** The core keeps every `Find` it sent and has had no answer for, oldest first,
  at most 64 (past that the oldest is forgotten). A `WebEvent::Found` of a page answers
  that page's oldest such find and removes it; `Found(false)` names its text (R9). An
  answer with no find waiting names the last text searched for.
- **R74.** `web-scroll-half-*` scroll by ±0.5, `web-scroll-page-*` by ±0.9 screenfuls times
  the count (`scrollScreens`); `web-scroll-top`/`-bottom` scroll to the end
  (`scrollTo`). The element scrolled is the document's scrolling element when it can
  scroll more than 1 CSS px, else the largest (by area) of the first 3000 `main`,
  `[role=main]`, `div`, `section`, `article`, `ul` elements with `overflow-y` `auto` or
  `scroll`, at least 50 CSS px tall, that can scroll.
- **R75.** A key scroll glides: each animation frame pays `owed × (1 − e^(−dt/70))` CSS px
  of what is owed (`dt` the frame's ms, clamped to 1..64), at least 0.09 px per ms; a
  reversal or another element drops what was owed; if no frame comes for 250 ms the rest is
  paid at once. With the document hidden or `prefers-reduced-motion: reduce`, or glide
  turned off, it scrolls at once.
- **R76.** Zoom is the page buffer's and stays as it navigates: `web_zoom` is 100 until set.
  `web-zoom-in`/`-out` go to the next larger/smaller of the steps `30 50 67 80 90 100 110
  125 150 175 200 250 300 400 500` (percent); `web-zoom-reset` to 100. Each sends
  `WebCommand::Zoom { percent }` clamped to 30..500 and says `Zoom <percent>%`.
- **R77.** Visual state on a page is the page's own selection (WV-0015, WV-0018):
  `web-visual` and `web-visual-line` set evil's visual state and ask `visual(linewise)`.
  The `web-select-*` commands ask `select(direction, unit, count)`, which runs
  `Selection.modify('extend', ...)` `clamp(count, 1, 10000)` times; units are
  `character`, `line`, `word`, `lineboundary`, `sentence`, `documentboundary`.
- **R78.** If the page has no cursor in view to start from (`(sel DOC 0 "line")` or
  `(sel DOC 0 ...)`), visual state ends and, with the page current and no prompt, marks
  are shown to choose where (R72), linewise for `"line"`.
- **R79.** `web-select-yank` asks `selectYank()`: the selection's text, at most 1 000 000
  UTF-16 code units, comes back as `(sel DOC 1 TEXT)`; non-empty text is pushed on the kill
  ring with `Copied <n> character(s)` (`n` in characters), empty says `Nothing is
  selected`; the page keeps a caret at the selection's start. `web-visual-end` asks
  `selectEnd()` (a caret where the moving end was). `web-select-exchange` swaps the ends
  (not in linewise).
- **R80.** `web-copy`, `web-cut`, `web-select-all` send `WebCommand::Edit` (the view's own
  Edit actions with the system pasteboard). `web-paste` types the newest kill ring entry
  into the focused field, or into the field that last had a trusted focus (`paste(text)`);
  with an empty kill ring it says `Nothing to paste`. `s-x` outside insert and visual state
  is not `web-cut`: it is the global `cut-selection`, which has nothing to cut on a page
  and says `Nothing selected`.
- **R81.** `web-copy-url` pushes the page's URL (`Copied <url>`); `web-yank-text` pushes the
  buffer's text, the mirror's projection (`Copied the page's text (<n> characters)`).

### History

- **R82.** A visit is recorded when a page of the `default` profile commits a document, or
  a script moves it (R41), while `history` is on: the URL as the history keeps it (R83) is
  added with 1 visit and `first_visit = last_visit = now`, or its entry's visits grow by 1
  (saturating), `last_visit = max(now, last_visit)`, and its title is replaced if the page
  has one. A title arriving later replaces the entry's title. Pages of `private`, and URLs
  not kept, are never recorded.
- **R83.** `history_url(url)` is `None` unless the scheme is `http` or `https`. Otherwise the
  user name, password and fragment are removed, and the query too unless
  `history-keep-searches` is on and the URL is a result page of the search engine (same
  scheme, host, port and path as the engine's template with `%s` filled, and a non-empty
  query).
- **R84.** A title is kept with control characters as spaces, trimmed, at most 300
  characters; an empty one is none.
- **R85.** `frecency(visits, last_visit, now) = 10 × ln(1 + visits) × 0.5^(age_days / 30)`,
  `age_days = (now − last_visit) / 86 400` (seconds, editor's clock).
- **R86.** Past `HISTORY_MAX` entries (or `set_history_max`), the entries with the lowest
  frecency (ties: the older `last_visit` first) are removed until `max − max / 20` remain;
  the URL just visited is never removed.
- **R87.** `history_delete(url)` forgets the entry for `url` as kept, or as a page shows it
  (converted by R83). `history_clear(None)` forgets all; `history_clear(Some(d))` those
  with `last_visit < now − d × 86 400`. `clear-history` asks a yes first (`Forget every
  page of the history?` or `Forget the pages not visited in the last <d> days?`) and says
  `<n> pages forgotten` (`1 page forgotten`).
- **R88.** `set-history` and `set-history-keep-searches` take `yes on t true` or `no off nil
  false` (or a boolean); turning recording off keeps what is there.
- **R89.** The URL prompt of `browse-url`, `browse-url-new-buffer` and `browse-history`
  starts with empty input, but for `browse-url`'s from a page, which starts with the
  page's URL, point at its end. It offers, after the typed text itself (only for `browse-url*`, read as `parse_location`
  reads it), the open page buffers of the workspace (most recent first, not the one the
  prompt was opened from), the bookmarks (R92), then the history, one candidate per URL in
  that order of precedence. Matching and ranking run on the thread `edom-url-match`.
- **R90.** Each input word must match the URL (lower case, without `https://` or
  `http://` and `www.`) or the title (lower case): score 40 at the start, 25 at a word
  start, 15 inside a word, 8 as word prefixes or an initialism
  (`component_matches`); a word's score is the better of URL and title; the item's
  quality is the mean, +20 if the folded URL starts with the whole folded input. The rank
  is quality + frecency of the history entry for the URL (or for the URL without query
  and fragment), + 8 for a bookmark; ties by later `last_visit`, then URL. At most 200
  are offered.
- **R91.** In `browse-history`, `C-. d` forgets the selected page. Accepting an open page's
  candidate switches to that buffer.

### Bookmarks and keywords

- **R92.** The core keeps no bookmarks. The URL prompt's bookmark candidates are the
  `url-candidates` of every package (name, URL, title; the title is shown, else the
  name). A location whose first word equals a `url-keywords` keyword (ASCII
  case-insensitive) is the keyword's URL with `%s` replaced by the rest, form-urlencoded,
  and `%S` by the rest as typed. Keywords are tried before every other reading of a
  location.

### Profiles and cookies

- **R93.** A page is in `default` unless put in another. `browse-url-in-profile` opens a
  location in the current page if it is a web page of that profile, else in a new page
  buffer; a location the host does not show is opened as `browse-url` opens it.
  `browse_in_new_buffer` accepts only `http:` and `https:` URLs (`page-error` `Not a web
  address: <location>`), asks the network choke point, and opens the URL in a new page
  buffer of the current workspace without showing it. An unknown profile fails with
  `bad-input` `No profile "<name>"; the profiles are default, private`.
- **R94.** `web-switch-profile` closes the page's view and opens its URL in a new view of
  the other profile (`Loading <url> in the <profile> profile...`); the same profile says
  `The page is in the <profile> profile already`.
- **R95.** Sessions keep the profile of every page not in `default`; a page of `private` is
  never kept; a profile this build does not know comes back as `default`.
- **R96.** `web_profile_saved(p)`: `private` never; `default` unless set otherwise.
  `web-set-profile-saved` with `private` and yes fails with `bad-input` `The private profile
  is never saved`.
- **R97.** Cookies (shell, WV-0024, WV-0026, WV-0059): every profile's store is in memory.
  At start, on a thread of its own, the shell gets the key (the Keychain may ask the owner),
  opens each saved profile's jar and puts its cookies in the store; the profile's pages
  start loading only then (`Event::ProfileReady`). A change of a saved profile's cookies is
  saved 750 ms after the last change of a burst. On quit each saved profile is saved once
  more (waiting at most 3 s) and every profile not saved has its jar removed.
- **R98.** The `default` profile's other site data (local storage, IndexedDB, ...) is kept
  between runs, sealed with the cookies' key, when the run keeps site data (the owner's
  plain run, or `--web-keep-site-data`); quitting ends the profile's views and seals a
  steady copy of it (R198), waiting at most 20 s, and a later start seals what was left. Until the start thread is done no view of such a profile
  is made. `private` never keeps site data.
- **R99.** `web-site-data` asks every profile's store (`FetchSiteData`) and lists the sites
  and kinds in `*web site data*` once all have answered; without a host it fails with
  `page-error` `Web pages are not shown in web views in this run`. `web-clear-site-data`
  removes one site's data from one profile; `web-clear-profile` all of one profile's
  (`ClearSiteData`).

### Downloads

- **R100.** A response the view cannot show, or an attachment, is downloaded by the host to
  a file in a directory of its own under `edom-downloads` in the temporary directory, and
  quarantined (§7) before it is reported as `WebEvent::Downloaded`. The editor owns the
  file from then on.
- **R101.** A download that looks like a PDF (media type `application/pdf` or
  `application/x-pdf`; or no type, `application/octet-stream` or `binary/octet-stream` with
  a name or URL ending `.pdf`, ASCII case-insensitive) is first offered to what waits for
  the page's next PDF (R104). Otherwise it is kept (R102).
- **R102.** Keeping a download: without a downloads directory the file is removed and the
  message is `<name> was downloaded but not kept: no downloads directory is set`. With one,
  the directory is made, a free name is taken exclusively (`create_new`) and the file moved
  onto it, trying up to 16 times; the message is `Downloaded <path>` (abbreviated). On
  failure the file is removed and the message says why. The temporary directory is removed
  once empty.
- **R103.** Names. The suggested name loses format characters that hide text (bidi
  overrides, zero widths); `/ \ : NUL` and control characters become `_`; leading dots and
  white space and trailing white space go; empty becomes `download`; it is cut to 240
  bytes at a character boundary keeping an extension of at most 16 bytes. A free name is
  the name, else `stem (n).ext` for the first free `n` in 2..9999, else `stem
  (<nanoseconds>-<k>).ext`; never a name that exists.
- **R104.** `web_capture_pdf(buffer, what, then)` replaces what waited for the page's next
  PDF and sends `CapturePdf { on: true }`; the host then downloads the next PDF of the
  page's main frame instead of showing it. `web_pdf_arrived` hands it to `then` once and
  sends `CapturePdf { on: false }`. `web-save-next-pdf` arms a capture that keeps the PDF
  in the downloads directory, or, run again while armed, cancels it (`The page shows PDFs
  again`).
- **R105.** `WebEvent::DownloadFailed` says `Downloading <url> failed: <message>` (or `A
  download failed: <message>`). Downloads of a view that is destroyed are quarantined and
  removed.

### Dialogs and permissions

- **R106.** A page's question (camera and/or microphone, device motion, `alert`,
  `confirm`, `prompt`, a file to upload) arrives as `web_question(buffer, request, origin,
  main_frame, question)` and is answered with `WebCommand::Answer { request, answer }`;
  `None` refuses. A buffer that is not a web page is refused at once.
- **R107.** A permission question whose every kind is granted with `always` for (profile,
  origin) is answered yes at once, saying `<origin> uses <what> (always allowed;
  web-revoke-permission takes it back)`.
- **R108.** Refused without asking (SEC-0100), with the message `<origin> <why>`: a page no
  window shows (`asked from a page no window shows: refused`); a page with 3 questions
  queued (`asked too many questions at once: refused`); a page that asked 5 questions in
  the last 10 s, monotonic (`asked too many questions: refused for a while`).
- **R109.** Questions are asked one at a time in the minibuffer, in arrival order, when no
  other prompt is open; a question whose page is gone is refused. A prompt left without an
  answer (`C-g`, `ESC`) refuses, and the next question is asked.
- **R110.** Prompts, with `<origin>` the origin without `https://` and `<frame>` empty for
  the main frame or ` (a frame in <page origin>)`:
  - permission: `<origin><frame> wants <what>: y / n / always for this site `,
    candidates `n y always`; `y` grants this once, `always` grants and keeps it, anything
    else refuses.
  - alert: `<origin><frame> says: <text> (RET) `.
  - confirm: `<origin><frame> asks: <text> (y or n) `, `y` is OK.
  - prompt: `<origin><frame> asks: <text> `, the page's default as initial input.
  - upload: `<origin><frame> wants a file to upload: `, from the buffer's default
    directory; one existing file (or directory when the page asked for directories) is
    sent, anything else sends nothing (`Nothing uploaded: <path> is not a file`). It is a
    file prompt as find-file's (category `file`: paths complete, annotated, the files
    opened last first; spec/input/minibuffer.md#R105, R106), with no preview.
  A page's text is shown on one line: control characters and white space runs become one
  space, at most 300 characters then `…`.
- **R111.** What `always` grants is kept per (profile, origin, kind); those of `private`
  last for the run. Geolocation and notifications are never asked about (WebKit refuses
  both). `web-revoke-permission` takes back one grant or `all`.

### Field editing in a buffer

- **R112.** `web-edit-field` (`C-g` while the page has the keyboard) asks `editField()`. The
  page answers kind `none` (no editable field, or a `select`), `secret` (R23's rule),
  `readonly`, `large` (more than 1 000 000 UTF-16 code units), or `input`, `textarea`,
  `contenteditable` with a label (first 60 UTF-16 units of `aria-label`, `name`, `id` or
  `placeholder`) and the value. Only the last three open a buffer, in the page's
  workspace, with a left-aligned text column by default, never kept in the session.
  `web-edit-field-commit` writes it back with
  `writeField(id, text)`; the buffer goes when the page answers `(written DOC ID 1)`; a page
  that navigated or lost the field keeps the buffer and says so. `web-edit-field-abort`
  gives up.

### The reader and view-html

- **R113.** `web_reader_html(buffer)` takes the mirror's first `article` element (depth
  first), else its first `main` or `role=main`, else the mirror's top. It writes, as HTML,
  that subtree without `nav footer aside form button input select textarea label dialog
  menu`, without the roles `navigation banner contentinfo complementary search`, and
  without `header` outside an `article` below the root (the root itself is always
  written). Only `h1`-`h6 p ul ol li blockquote pre code em strong b i a table thead tbody
  tr td th dl dt dd figure figcaption section div hr br sup sub` are written as elements
  (other elements as their children); an `a` keeps only `href`, made absolute against the
  page's URL. The document is `<!doctype html>`, UTF-8, titled `Reader: <title>` (title,
  else URL), with an `<article>` of max-width 42em, font size 18 px, line height 1.6, and an
  `h1` of the title. A body of only white space and angle brackets gives `None`.
- **R114.** `web-reader` shows that HTML as a page the editor renders (a new buffer, text in
  the tree), failing with `page-error` `The page has no text to read yet` when there is
  none.
- **R115.** `view-html` reads a file through the editor's file access on the calling
  thread and shows it as `browse-url` shows a file: a read-only page buffer, styled by its
  own stylesheets (fetched in the background), no scripts, no images; a buffer that shows
  the same URL is reused and read again. Without an argument it prompts `View HTML file: `;
  a non-string argument fails with `bad-input`.

### The content blocker

- **R116.** The blocker blocks only when it has a directory (`set_blocker_dir`), is
  enabled, and the host shows web pages. Blocking is the web view's: the core converts
  filter lists into content-rule-list JSON and sends `SetRuleLists`; the host compiles or
  finds each list by id, attaches the lists to views whose site the blocker applies to, and
  answers each with `web_rule_list_event`.
- **R117.** Lists. The default lists are `DEFAULT_BLOCKER_LISTS` (EasyList, EasyPrivacy,
  Peter Lowe's list in ABP format, uBlock Origin's `filters.txt`, `privacy.txt`,
  `badware.txt`). `set_blocker_lists` accepts only `http:`, `https:` and `file:` URLs
  (`bad-input` `<url> is not an http:, https: or file: URL`), drops duplicates keeping the
  first, saves the settings and refreshes. `blocker-set-lists` reads URLs separated by
  white space, where the word `default` stands for the default lists.
- **R118.** Fetching, on the thread `edom-blocker` through the network choke point as the
  principal `blocker`, each at most 64 MiB with a 60 s timeout: a list is fetched when
  forced, when it has no copy, or when its copy is at least `BLOCKER_MAX_AGE` (4 days,
  editor's clock) old. A copy is kept at `<dir>/lists/<FNV-1a 64 of the URL, 16 hex>.txt`,
  written atomically. A failed fetch keeps the old copy in use and records the error.
- **R119.** `!#include NAME` lines in force are fetched and appended (after `\n! included:
  NAME\n`). A name is fetched only if it contains no `..`, `:`, `\`, `%`, `?` or `#`, does
  not start with `/`, and resolves to the same origin under the list's own directory
  (SEC-0102); otherwise the whole fetch of the list fails and the old copy stays.
- **R120.** `!#if EXPR` / `!#else` / `!#endif` choose the lines in force, as the directive
  expression evaluates.
- **R121.** Conversion keeps every rule within what WebKit parses: ASCII `url-filter`
  without alternation, `{n,m}` or class escapes; `if-domain`/`unless-domain` lower-case
  punycode, never both, never empty; at most `WEBKIT_MAX_RULES` per list. A filter is never
  converted to one that blocks or hides more than it says; what cannot be converted is
  skipped and counted by reason (regular expressions, `badfilter`, `redirect`,
  `removeparam`, `csp`, scriptlets, procedural selectors, and so on).
- **R122.** A filter without a type option applies to every resource type but
  `top-document` and `popup`. Type options map: `script`; `image` (and `svg-document`);
  `stylesheet`/`css`; `xmlhttprequest`/`xhr` → `fetch`; `subdocument`/`frame` →
  `child-document`; `font`; `media`; `websocket`; `popup`; `document`/`doc` →
  `top-document`; `ping`/`beacon`; `other` (and `csp-report`); `object` → nothing.
- **R123.** Each rule list is complete in itself, in the order: hiding rules, exceptions to
  hiding, blocking rules, exceptions to blocking, `$important` blocking rules, exceptions
  for whole pages. Blocking rules beyond `rules_per_list` (default 50 000) go to further
  lists, each with all the exceptions. Up to 250 selectors are joined into one hiding rule;
  a selector WebKit may not parse gets a rule of its own.
- **R124.** A rule list's id is `edom-blocker-<FNV-1a 64 of its content and the converter
  version, 16 hex>-<rule count>`, so an unchanged list is not compiled again.
- **R125.** A result of a refresh superseded by a later one (generation) is dropped. If the
  new rule lists have the same ids as those in force (none failed), nothing is sent.
- **R126.** At `set_blocker_dir`, the settings file is read and, if the blocker is active,
  the rule lists of the last run are asked for by id at once (`json` empty, rule count from
  the id's last `-` field), before anything is converted; a host that does not have one
  answers `Failed`, and then the core converts again.
- **R127.** `blocker_applies(url)` is false without a directory or when disabled;
  otherwise it starts a refresh (not forced) when none is running and the last check is at
  least `max_age` old (10 min if a fetch had failed), and returns whether the URL's site is
  not on the allowlist. The shell asks it after `web_navigation` allowed a main-frame
  navigation and attaches the lists to that view or removes them.
- **R128.** The allowlist holds sites (§2), sorted; a URL is allowed when its site is
  an allowed site or below one (`host == site` or `host` ends with `.` + `site`).
  `blocker-toggle-site` toggles the page's site and reloads the page, saying `Blocker off
  for <site>` / `Blocker on for <site>`; it fails when a domain above the site keeps it off.
- **R129.** `blocker-mode` off sends no rules to views (an empty set); on fetches, converts
  and sends them. `blocker-update` forces every list. Both require a directory (`blocker-
  error` `The blocker is off for this run (--no-blocker, or no directory for its lists)`).
- **R130.** `blocker_mode_line(buffer)` is `None` for a non-web buffer, else `blocker off`
  (no directory or disabled), `blocker off here` (allowed), `blocking` (every rule list
  ready) or `blocker starting`.
- **R143.** The mode line's `blocker` segment shows `blocker_mode_line` on a web page, and
  a click on it runs `blocker-status` (BL-0006 as revised).
- **R131.** `blocker-status` writes the report (whether the blocker applies to this page,
  each list with when it was fetched and what was converted and skipped by reason, each
  rule list's rules, bytes of JSON and state) to `*blocker*` and says its first two lines.
- **R132.** The host compiles a rule list in a process of its own: the shell run with
  `--compile-rule-list <dir or -> <id>` reads the JSON on standard input and exits 0 on
  success, 1 on failure (the reason on standard error), 2 without both arguments.

### Web extensions

- **R133.** Supported: Safari web extensions (`com.apple.Safari.web-extension` app
  extensions) of the applications in `/Applications` and `~/Applications`, found and
  signature-checked by the host, through WebKit's `WKWebExtension` (macOS 15.4 and later;
  none before). An extension's id is its bundle identifier. Every page view is a tab of its
  profile's controller; the core tells which page is shown (`Activate`) and when a page's
  URL, title or loading state changed (`TabChanged`).
- **R134.** Nothing runs until the owner enables it (`web-extension-enable`, owner-only):
  the minibuffer shows its name, team (or signed ad hoc), API permissions and match
  patterns and asks once; only `y` grants all and starts it. At every start an enabled
  extension is started again without a question only if it is still installed, its
  signature is valid, and its team equals the team recorded when it was enabled; otherwise
  it is not loaded and the message says why. Ad hoc signatures are accepted only in test
  runs.
- **R135.** Extensions run in `default`, with storage WebKit keeps between runs; in
  `private` only one the owner allowed with `web-extension-private`, with storage in
  memory.
- **R136.** What an extension asks for later (permissions, URLs, match patterns) is asked
  one question at a time in the minibuffer; both answers are remembered per extension; a
  URL is remembered as its site's pattern; an unanswered question is refused.
- **R137.** `tabs.create`, `windows.create` and the options page open new page buffers in
  the extension's profile, current unless asked for in the background; allowed URLs are
  `http(s)` through the network choke point, `about:blank`, and the extension's own pages
  of its own base URL. An extension's own pages are page buffers shown without edom's
  scripts, never mirrored and never kept in the session. `web-extension-popup` shows the
  action popup over the page; while it is shown over the buffer shown and no prompt is
  open it has the keyboard except `ESC` and `C-g` (`web-extension-popup-close`).
- **R138.** `web-extension-disable` stops the extension everywhere, closes its own pages
  and forgets what it was granted.

### Certificates of local hosts

- **R139.** A main-frame navigation to a local host that fails on an untrusted certificate
  (`WebEvent::UntrustedCertificate`) asks the owner (a typed key, never Lisp) whether to
  trust that certificate (SHA-256, 64 hex digits) for that host in that profile; a yes pins
  it (`SetCertificatePins`) and loads the page again. A different certificate later asks
  again, saying it changed. A public host is never asked about. Pins of `private` last for
  the run.

### Bounds on what a page sends

- **R144.** The view's history in `WebEvent::State` holds at most 64 entries before the
  current one and 64 after it (`HISTORY_LIMIT`, the newest 64 back and the nearest 64
  forward); `browse-back` and `browse-forward` reach no further than those.
- **R145.** A buffer named after a page's URL (`Committed`, R5) gets
  `unicode::shown_name(url, 200)`: at most 200 characters and `…`. Every name or text a
  page chooses and edom shows (title R6, URL, dialog text R110, R151) is at most 201
  characters with the ellipsis, without format characters (`unicode::hides_text`).
- **R146.** A page's mirror holds at most `MIRROR_MAX_NODES` (20 000) mirrored nodes
  (`MirrorStats::nodes`) at every moment, however many patches arrive. A patch whose parts
  would bring the mirror above the bound is dropped as R37 drops a patch that does not fit
  (counted in `dropped`, a snapshot asked); the snapshot that follows is bounded by R24.
- **R147.** Messages of one page waiting for the mirror thread hold at most
  `4 × MIRROR_MAX_MESSAGE` (32 MiB, bytes of UTF-8). A message past that is dropped and
  counted in `dropped`, and one `resync()` is asked once fewer than half of those bytes
  wait. In one `poll_background`, of a page's built messages, a snapshot makes the
  snapshots and patches of that page built before it unnecessary: only the last snapshot
  and what was built after it are applied; the others are dropped off the editor thread
  (`work::drop_elsewhere`) without counting in `dropped`.
- **R148.** A page has at most one `resync()` outstanding: after asking, the core asks
  again only once a snapshot of the mirror's document or a newer one was applied, or
  2000 ms (monotonic) passed.
- **R149.** The tree's journal keeps 16 384 changes. When more changes than that happened
  since a page's last mirror update (`changes_since` is `None`), the next patch of that
  page does not fit (R36): it is dropped and a snapshot asked (R37).

### Bounds on questions, downloads and extensions

- **R150.** A question's text (alert, confirm, prompt) is shown with the characters of
  `unicode::hides_text` removed, then R110's one-line rule. A `prompt`'s default text is
  given as initial input with those characters removed, control characters and line
  breaks as spaces, at most 4096 characters.
- **R151.** Of the questions of one page refused at once by R108's limits, only the first
  in each `WEB_QUESTIONS_WINDOW` (10 s, monotonic) says so in the echo area; the others
  are refused with no message, so that a page calling `alert` in a loop neither floods
  `*Messages*` (1000 entries) nor leaves the owner's messages scrolled away.
- **R152.** Permission questions (camera, microphone, motion) and upload questions are
  owner-only prompts: answered only by keys the owner types at them, after SEC-0086's
  delay; Lisp, a package, a macro and remote control cannot answer them (`busy`,
  SEC-0059). Keys typed into the page before the question appeared never answer it.
- **R153.** What the core keeps per page buffer for its questions (the 10 s window of
  R108, queued questions) is forgotten when the buffer goes; a queued question of a buffer
  that went is refused (`WebCommand::Answer` with `None`) when the buffer goes, not when
  it is reached.
- **R154.** A page starts at most 5 downloads in 10 s (monotonic) and has at most 3 under
  way. A download past either is cancelled by the host before any byte is written and the
  echo area says `<origin> started too many downloads: refused`. A download's size is
  bounded only by the disk; a write that fails ends the download (R157).
- **R155.** A download that cannot be quarantined (R100, §7) is not reported as
  `Downloaded`: its file and directory are removed and it is `DownloadFailed` with the
  message `it could not be quarantined: <why>`. The same holds for every file the host
  hands the editor from a download (extension downloads included).
- **R156.** The host's temporary name for a download is `clean_name` of the suggested
  name (R103's rules, at most `DOWNLOAD_NAME_BYTES` bytes). A free name (R103) is at most
  255 bytes: the stem is cut at a character boundary to make room for ` (n)` or
  ` (<nanoseconds>-<k>)`.
- **R157.** A download that fails, is cancelled, or whose view is destroyed leaves no
  file: its temporary file and its directory under `edom-downloads` are removed; a file
  the editor could not keep (R102) is removed too.
- **R158.** An extension has at most 3 questions queued and asks at most 5 in 10 s
  (monotonic); more are refused without asking (`Answer` with nothing allowed) and the
  first refusal in a window says `<name> asked too many questions: refused`.
- **R159.** An extension opens at most 10 page buffers (`OpenTab`) in 10 s (monotonic);
  past that `OpenTab` is answered with no buffer and the first refusal in a window says
  `<name> opened too many pages: refused`. `Tab { Activate }` and `Tab { Close }` act only
  on web pages (non-pages are ignored) and never while a prompt is open: then they are
  ignored.
- **R160.** An extension's badge is shown with the characters of `unicode::hides_text`
  removed, control characters and line breaks as spaces, at most 16 characters (then
  `…`); its name in the badge is its first word, at most 10 characters (cleaned the same
  way).

### Lists and files bounded

- **R161.** A URL as the history keeps it (R83) longer than 8192 bytes is not recorded.
  The history file the writer writes is never one its reader refuses (§5): when the text
  would exceed 16 MiB, the entries of lowest frecency (R86's order) are removed from the
  history until it fits.
- **R162.** A list's `!#include` lines are followed one level deep (an included list's own
  includes are not), at most 16 of them; the list with what it includes is at most
  `BLOCKER_MAX_LIST_SIZE` (64 MiB) in all. Past either the whole fetch of the list fails,
  the old copy stays (R118), and the error names the bound. No copy is written that the
  reader (R118, 64 MiB) would refuse.
- **R163.** The rule-list compiler process (R132) is killed after 120 s (monotonic); the
  list is then `Failed` with `the rule compiler took longer than 120 s`, and the next
  refresh may try it again.
- **R164.** The local network guard (§7) fails closed: until it is attached, no view loads
  a page (loads wait, as now); if the rule-list store is missing or WebKit refuses the
  guard's list, no view loads a page whose host is not local, each such load fails with
  `Web pages are off in this run: the local network guard could not be made: <why>`.

### Errors, crashes and ordering

- **R165.** Web content process crash: after `WebEvent::Terminated` the page's mirror,
  history, zoom and profile stay as they were and the page is not reloaded by edom; only
  `browse-reload` (or another navigation) starts a new process. Questions and navigation
  decisions the host still holds for that view are answered (refused) at once.
- **R166.** If the mirror thread ends (a panic while building), the next message of any
  page starts a new one, which knows no page; each page's next patch is then one it
  cannot place (R37), so the page is asked for a snapshot. No message is lost silently:
  every message sent to a thread that ended counts in `dropped`.
- **R167.** A panic while handling one host event, or inside `web_event`,
  `web_navigation`, `web_question` or a mirror apply, loses only that event: the events
  after it in the batch are still handled, the navigation it was deciding is refused, the
  question it was asking is refused, and the private-log state of R10 is as before the
  event (unwinding restores it).
- **R168.** Ordering. The host reports a view's events in the order WebKit gave them and
  the editor handles them in that order. Mirror messages are built off the editor thread
  and may be applied after later events of the same view (a `Committed` may come before
  the last snapshot of the document it replaced); R34 and R141 order documents, R36
  orders patches against the tree. A patch built against a snapshot that was dropped or
  never applied does not fit (R36) and is healed by R37.
- **R169.** Keyboard states. A web page is in exactly one of `normal` (`typing` off),
  `insert` (`typing` on, passthrough off; `auto` when a focus report gave it) and
  `passthrough` (`typing` and passthrough on); `focus_kept` is only ever set in `normal`.
  Transitions, and no others:

  | From | Event | To |
  |---|---|---|
  | normal | `web-insert`, a user focus report (R47), a hint on a field (R70) | insert |
  | normal, insert | `web-passthrough` | passthrough |
  | insert | `ESC` (R53, sets `focus_kept`), `(focus DOC 0 ...)` when `auto` | normal |
  | passthrough | `S-ESC` | normal |
  | insert, passthrough | `Committed`, `Terminated`, the view closed for another profile (R61) | normal |
  | normal with `focus_kept` | `web-insert`, a scroll key's blur (R56), giving the keyboard | normal without `focus_kept` (or insert) |

- **R170.** No key press or release of a chord in `web_kept_keys` reaches a web view's
  page while that page has the keyboard, and no key press reaches any web view's page
  while no page has the keyboard, whoever is first responder (WV-0062: ESC once reached
  the page and closed its popups; WV-0063: a PDF view kept the leader).

### Profiles and their files

- **R171.** Without the cookie key (the Keychain refused or failed, or the key does not
  match `key-check`), no jar, site data archive, permissions, extensions or certificates
  file is read or written in the run; every profile starts empty, and the echo area says
  `Cookies of web pages, enabled web extensions and permissions granted to sites are not
  read or saved in this run: <why>`.
- **R172.** A jar that was not read at start, for any reason (an I/O error included), is
  never written over in that run: the profile is not saved until a jar was read or found
  absent. A jar set aside never replaces an earlier `cookies.jar.bad`: the second is
  `cookies.jar.bad.1`, and so on (as site data archives are numbered). A jar the writer
  would make over 64 MiB (`JAR_LIMIT`) is not written; the last jar stays and the echo
  area says `Cookies not saved: too large`.
- **R173.** A site data archive (§5) that does not open (another key or profile, cut
  short, changed, a newer version) or is older than the last one sealed is renamed
  `site-data.sealed.bad` (a number added if taken) and the profile starts without site
  data. Paths in an archive with an empty, `.` or `..` component, or longer than 4096
  bytes, refuse the whole archive. A live directory found with the `site-data.live` note
  (a crash, or a quit that could not seal a steady copy, R198) is sealed again at start,
  once it has not changed for 600 ms, and used; one found without the note is removed.

### Documents, focus and what a page writes (second pass, 2026-11-21)

- **R174.** Acting on an element names its document. Page ids restart at 1 in every
  document (R19), so id `N` of an old mirror is another element of the new document. Every
  `WebCommand::Eval` that names a page id (`activate`, `focus`, `setValue`, `remove`,
  `markChosen`, `writeField`, and a chosen hint's activation) MUST carry the document name
  of the mirror or message the id came from, and the script MUST do nothing when that is
  not its own `DOC` (`writeField` then answers `(written DOC ID 0)`). The mirror is
  *current* once a snapshot of a document was applied after the view's last `Committed`;
  until then `web-click`, `web-focus`, `web-set-value`, R44's batch requests and
  `web-edit-field-commit` MUST fail with `page-error` `The page has shown another
  document since` and send nothing.
- **R175.** A focus report is a user focus (R47, R48) only if the focused element is the
  target of the trusted `mousedown` or `touchstart` that started the 1000 ms, or contains
  it, or is the control of a `label` that does, or is the element the editor asked to focus
  (`activate`, `focus`, `focusFirstField`); and it is visible (`checkVisibility()`) and at
  least 2 × 2 CSS px. A field the page itself moves the focus to within 1000 ms of a click
  elsewhere does not get the keyboard. The field `web-paste` falls back to (R80) is the
  last field that had a user focus by this rule (WebKit marks the `focusin` of a page's own
  `focus()` trusted, so `isTrusted` alone does not say the owner chose it).
- **R176.** The history writer MUST write within 5 s (monotonic) of the first change not
  yet written, however often changes come after it; a page that changes its title every
  250 ms does not postpone the write. A crash loses at most the last 5 s of history.
- **R177.** A page records at most 20 visits by script moves (R41) per document; past
  that, a script move still changes the page's URL and title but adds no history entry and
  grows no visits. A visit recorded on `Committed` (R82) is not bounded by this.
- **R178.** An `always` grant (R107) answers a question only when R108 would let it be
  asked: a page no window shows is refused, with R108's message, even with a grant. A grant
  given to a frame (`main_frame` false) is kept with the top-level origin it was given
  under and answers only questions of that frame origin under that top-level origin; a
  grant given to a main frame answers that origin's main frame and its frames of the same
  origin.
- **R179.** A popup an extension opens itself (WebKit's `presentPopupForAction`, from
  `action.openPopup()`) when `web-extension-popup` did not run in the last 1 s (monotonic)
  MUST be refused (its completion handler is given an error), with `<name> wanted to show
  its popup: refused (g p shows it)` at most once per 10 s per extension. Only a popup the
  owner asked for has the keyboard (R137).
- **R180.** The certificate offered to pin (R139) is the one of the connection that
  failed: the host keeps the certificates it saw per (view, host, port), and
  `UntrustedCertificate` carries that view's; a certificate another view, profile or port
  saw is never offered. Pins stay per (profile, host).
- **R181.** The script keeps every message within `MIRROR_MAX_MESSAGE` (8 MiB, bytes of
  UTF-8 as the core counts them), attributes, hrefs and escapes included: the walk counts
  each item's encoded length and stops, marking the message truncated, before the message
  would pass the bound. A page's ordinary content (20 000 elements with long attributes,
  ~160 MB unbounded) then never makes a snapshot the core drops by R30, which would leave
  the mirror stale and have R148 ask for another every 2 s.
- **R182.** The host reads a script message's length (`NSString` `length`, UTF-16 code
  units, each at least one byte of UTF-8) before copying it out, and drops one longer than
  `MIRROR_MAX_MESSAGE` code units without copying it, counted as R30 counts; no copy of a
  message the core would drop is made on the main thread.
- **R183.** The mirror nests at most 512 elements deep (`MIRROR_MAX_DEPTH`). The script
  treats an element deeper than that as a wrapper (its children stand in its place), and
  its walk does not recurse per level; the mirror thread drops (R33) a message whose items
  nest more than 512 elements, and a patch that would make the mirror deeper than 512 does
  not fit (R36). Every walk over a mirror on the editor's thread is iterative
  (spec/core/tree#R55), the reader's (R113) included.
- **R184.** HTML the editor parses (`view-html`, a `file:` page, a page without a host, the
  reader's HTML) MUST make nodes nested at most 512 elements deep: the content of deeper
  elements is attached to the 512th. Converting the parsed document into nodes MUST NOT
  recurse per level on the editor's thread (spec/core/tree#R55); a file of any depth
  never overflows the thread's stack.
- **R185.** The reader (R113) writes an `a`'s `href` only when the absolute URL is
  `http:` or `https:`; any other (`file:`, `data:`, `javascript:`, `blob:`, `about:`,
  `webkit-extension:`) is written as its text without `href`, so that the reader never
  leads the owner to a top-level `data:` document R11 refuses in the view, or to a file a
  page chose.
- **R186.** Every echo-area message about a `private` page that the page or the host
  starts is kept out of `*Messages*` (R10), not only those inside `web_event` and
  `web_navigation`: `web_question` and the answers to its prompts (`<origin> uses ...`,
  `Refused <origin> ...`, `Uploading <path> to <origin>`, R108's refusals),
  `web_popup` (`A window of ...`), `web_link_in_new_buffer` (`Opened in a new buffer:
  ...`), and the downloads and PDF captures of private pages.
- **R187.** The text, nodes and attributes of a `private` page's mirror, its URL and
  title, and its field-edit buffers (R112) are refused to guarded principals and remote
  control's `eval` as a concealed buffer's are to every caller
  (spec/security/principals#R28): their reading queries fail with `effect-denied`; the
  owner's own code still reads them.
- **R188.** A key press is routed by the key gate (R59) as of after every earlier key press
  was handled by the editor: a key typed right after `i` (`web-insert`) goes to the page,
  and one typed right after `ESC` (`web-normal`) goes to the editor, however fast they are
  typed.
- **R189.** A view WebKit makes for a window a page opens (R17) MUST have the local network
  guard's rule list (and, unless its opener is exempt, the blocker's lists) in its content
  controller before it is returned to WebKit. What the opener writes into it at once
  (`window.open` then `document.write`, which loads no URL and asks no policy) is then
  guarded as the opener is.
- **R190.** Long lines across the seam. A mirror's projection may hold a line of up to
  524 288 UTF-16 code units (R24's text bound: adjacent texts merge across inline
  elements, and `pre` keeps its lines); wherever it is drawn (the reader, a buffer a Lisp
  command fills from it) it is drawn under spec/engine/rendering's long-line rules (R44 to
  R46), and every echo-area or prompt text built from what a page sent (`Following
  <text>`, `Search failed: <text>`, a hint's text, a field's label) is under
  spec/engine/rendering#R76. The browser's own cuts are R6, R65, R145 and R150; the core
  MUST NOT rely on the script for them (a content process may send any text within R30).

### Hardening, third pass (2026-11-22)

- **R191.** *A download kept on another volume.* When the downloads directory is on
  another file system than the temporary directory (an external disk, a network volume, a
  second APFS volume), R102's move fails with `EXDEV`. Keeping MUST then copy the file onto
  the name taken (R102's exclusive name), with its extended attributes (the quarantine of
  R100 and `spec/web/browser-security.md` among them), flush it, check that the copy
  carries the quarantine attribute, and only then remove the temporary file; a copy that
  fails, or that a file system will not let carry the attribute, is removed and the
  download is said not kept with the reason, as R102 says. The download MUST NOT be removed
  for `EXDEV` alone: it may be the answer to a form or a link that works once (D39).
- **R192.** *Visit times from a clock set ahead.* A `first_visit` or `last_visit` later
  than now plus one day (wall time, seconds) is from a clock that was wrong or a file
  written by hand; reading the history (R82's entries from the file) and recording a visit
  MUST take such a time as now, and `first_visit` MUST NOT be later than `last_visit`.
  Otherwise R85's age is 0 for it (`now − last_visit` saturates) until the clock passes the
  stored time, so the entry outranks every real visit in the URL prompt, R86 never
  removes it, and `clear-history` with a number of days (R87) never forgets it (D40).

### Hardening, fourth pass (2026-11-22)

- **R193.** *Quitting with downloads.* A download under way, or one waiting for
  `spec/web/browser-security#R24`'s question, is work a quit loses: every quit that asks
  about unsaved changes (`spec/shell/app#R46`, the paths of `spec/shell/app#R106`) MUST
  count them in its question (`1 download is not finished` or `N downloads are not
  finished`, `1 download waits for where to keep it`, ...), since a download may be the
  answer to a form or a link that works once (R191). A quit that goes on removes their
  temporary files. A file left under `edom-downloads` by a run that did not quit (a crash,
  `SIGKILL`, a power loss) was never kept; the next start of the instance (`spec/shell/app`,
  one instance) MUST remove that directory's entries older than its own start (D41).
- **R194.** *Files of another build.* Every browser file of §5 that has a version
  (the history, the HTTPS hosts, the permissions, the extensions, the certificates, the
  cookie jars, the site data, the blocker's state) MUST, when it is of a version newer
  than this build reads, be left as it is: not written over, not set aside as broken, and
  not read as empty and then saved whole. The part keeps what it learns for the run and
  says so once, as the history does (§5: `history-error`). A file this build writes in a
  version an older build also reads MUST NOT carry a field that build would misread: a
  line with a field more is one the older reader skips, never one it reads with the field
  dropped. A file whose reader has a size bound (the HTTPS hosts' 4 MiB) MUST be kept
  under it by its writer, as R161 keeps the history under 16 MiB (D42).

Fifth pass (2026-11-22):

- **R195.** *Keeping a download does not hold the editor.* R191's copy to another volume
  (gigabytes to an external disk or a network volume) MUST be made off the editor's
  thread, the download said kept (`Downloaded PATH`) when the copy is renamed onto its
  name and said not kept on failure, as R191 says; the name stays taken meanwhile. The
  copy's temporary name beside the target (`.NAME.edom-PID.part`) MUST be removed when
  the copy fails, and one left by a run that did not quit MUST be removed by the next
  start, as R193's `edom-downloads` entries are, so that a crash in the middle of a copy
  does not leave a hidden file of the download's size in the owner's downloads directory.
  (D43.)

- **R196.** *A copy that fails keeps the download.* When R191's copy to another volume
  fails (the volume is full or removed, or refuses the quarantine attribute), the partial
  copy and the name taken MUST be removed, and the downloaded file MUST be kept in edom's
  downloads area and the owner told where, so it can be kept by hand: it may be the answer
  to a form or a link that works once. It is removed only by the owner or by R193's sweep.
- **R197.** *A quit counts copies under way.* A copy of R195 under way is work a quit loses:
  R193's question MUST count it (`1 download is being copied`). A quit that goes on MUST
  remove the empty file holding its name and its `.part`, leaving the download where R196
  keeps it; the next start MUST remove such an empty file whose `.part` beside it remains.

### Site data at a quit (2026-11-24)

- **R198.** *A quit seals only a steady copy.* Before a quit seals a profile's site data
  (R98) it MUST end every view of that profile, unload the profile's extensions and make
  no view of it again in the run; then wait until the live directory (its files' paths,
  sizes and modification times) has not changed for 600 ms (`SETTLE_QUIET`), at most 6 s
  (`SETTLE_MOST`); then seal it, listing it before and after, and seal again (up to three
  times, each after waiting up to 600 ms for it to hold still for 200 ms) if it changed. An archive whose
  files changed while they were read MUST NOT replace the archive at a quit: the archive
  stays as it was, and the live directory and its note stay for the next start (R173),
  which seals them once no WebKit of the last run writes. Once the archive is in place the
  note is removed before the live directory, so that a quit cut short leaves a directory
  without a note (removed at the next start), never a note over half a directory.
- **R199.** *Earlier copies.* Every seal (at a quit, at a start's re-seal, at a restore)
  MUST keep the archive it replaces as `site-data.sealed.bak.1`, the earlier backups
  moving to `.bak.2` and `.bak.3` (the oldest goes); the archive stays in place until the
  new one replaces it. `web-restore-site-data` (with no arguments) offers the backups the
  start found, with how long ago each was sealed, asks `Put back the default profile's
  site data as sealed WHEN, losing what sites stored since, and restart edom? (yes or
  no)`, and on `yes` restarts edom (`restart-edom`); from Lisp, `(run-command
  "web-restore-site-data" "N" "yes")` asks for it at the next quit and `"no"` takes it
  back. That quit MUST open backup N (which must open with the key and be this profile's;
  its generation is older, as every backup's, and is not refused for it), seal it anew as
  the next generation, keep the archive it replaces as `.bak.1` (so the restore is
  undone the same way), and remove the live directory and its note; a backup that does not
  open changes nothing. Without kept site data or a backup the command fails with
  `page-error`.
- **R200.** *Regression: a restart lost a site's login.* The owner, 2026-11-24: "the
  latest restart logged me out of game.example and reset my settings on it". Local storage and
  IndexedDB a page wrote before a quit or a restart MUST be there at the next start,
  whether written seconds before the quit or just before it, whether the origin was
  restored from the archive or first written in the run, and with a page still writing
  when the quit began (at least what it had written then). No WebKit process of the last
  run may leave plain files under the store's directory after a quit that sealed it (a
  quit that could not seal a steady copy leaves the live directory and its note, R198).

Eighth pass (2026-11-24):

- **R201.** *A closed profile stays closed.* Once a quit has closed a profile for its
  seal (R198), nothing in the run MAY make a WebKit store of it again: asking its cookies
  (a save the cookie observer scheduled before the quit, `Cookies::tick`), its site data
  (`FetchSiteData`, `ClearSiteData`, from Lisp timers or remote control while the quit
  waits), an extension controller or a download MUST be refused or dropped for it, and
  the cookie saver MUST schedule no save of it once the quit has begun. A store made again
  opens the live directory while the seal reads and removes it (D46).
- **R202.** *Forgetting reaches the earlier copies.* The backups of R199 hold every site's
  local storage and IndexedDB as an earlier quit had them. `web-clear-profile` of a
  profile that keeps site data, and a quit that removes the site data of a profile that is
  not saved (`SiteData::discard`), MUST remove its backups too
  (`site-data.sealed.bak.1` to `.bak.3`). `web-clear-site-data` of one site MUST say that
  the earlier copies keep that site's data until later quits replace them, and
  `web-restore-site-data`'s question MUST say that a copy sealed before a clear brings the
  cleared site's data back (D47).
- **R203.** *Earlier copies outlast restarts.* Restarts that come one after another (the
  owner checking a loss, a crash at each start that leaves the live directory for R173's
  re-seal) MUST NOT push every copy from before a loss out of the backups: of the three,
  `.bak.3` SHOULD stay the newest archive sealed at least 24 hours (wall time, by the
  file's modification time) before `.bak.2`, while seals rotate `.bak.1` and `.bak.2` only
  (D48).

Ninth pass (2026-11-24):

- **R204.** *A clear reaches what the next start restores.* `web-clear-profile` and
  `web-clear-site-data` of a profile whose site data is kept (R98) but is not in place in
  this run (the start could not put it in place, `place_sites`; its store is one in
  memory; the archive stays sealed for the next start) MUST either remove from the sealed
  archive and its backups what they clear (for a whole profile: the archive and its
  backups) or refuse with a message that says the sealed copy keeps it and the next start
  brings it back. Saying `Cleared the data of ...` while the next start restores it is a
  divergence (D51).

Tenth pass (2026-11-24):

- **R205.** *Forgetting a page does not lose the others.* When a deletion or a clear of the
  history rewrites a history set aside (`history.unopened`, `.N`;
  spec/web/browser-security.md#R53) and the rewrite fails (the disk is full, the seal
  refuses), the set-aside file MUST NOT be removed with every other page in it unless the
  owner cleared the history whole: the deletion is retried at the next start (the URL kept,
  sealed, in the `history.forgotten` mark) or the set-aside file is removed and the echo
  area says how many pages went with it. The rewrite MUST NOT hold the editor thread for
  more than one set-aside file per command (the rest at the next idle time), since each is
  up to `HISTORY_FILE_LIMIT` (16 MiB) read, decrypted, filtered, sealed and written. A
  restore (`history-restore-backup`) that took back every set-aside file that opens MUST
  remove the `history.forgotten` mark it reported. (D53.)
- **R206.** *Clearing what cannot be taken back is the owner's.* `web-clear-profile`,
  `web-clear-site-data` with no site, and `clear-history` remove the owner's kept state
  together with its earlier copies (R202, R204, spec/web/browser-security.md#R53): nothing
  restores it. Like their inverse (spec/security/principals.md#R56), they MUST be refused
  (`effect-denied`) for every principal but the owner, whatever was granted (the
  `external` capability, a command grant); a guarded package or remote control MAY clear one
  site. (D54.)

## 5. State and persistence

In memory, per web page: the mirror's document name, the tree change sequence at the
last mirror update, the page-id index, `typing`, `auto`, `passthrough`, `focus_kept`,
`view_at`, `going_to`, `MirrorStats`, the last drop reason, zoom, progress, security,
HTTPS-first fallback, opener. Per editor: the command queue, hints, last find text, the
held scroll key, the session's `http` hosts, questions, extension state, field edits.
The mirror thread keeps a description of each page's mirror (`Shadow`).

Files (the app's locations; scripted, measured and timed runs keep none unless given a
flag). All are written through the file choke point; the web directory is `0700`.

- **History**: `~/Library/Application Support/edom/history` (`--history-file`), mode
  `0600`, written whole and atomically by the thread `edom-history` 500 ms after the last
  change (and on flush):

  ```text
  file  = "edom-history " version LF *entry
  entry = first-visit TAB last-visit TAB visits TAB url TAB title LF   ; most recent first
  ```

  `version` is 1; times are seconds since 1970 UTC. A file over 16 MiB, not UTF-8, without
  the header, or of a newer version is not read, is not written over, and the history
  lasts the run (`history-error` `The history in <file> was not read: <why>; ...`). Lines
  that do not parse, URLs that do not parse and repeated URLs are passed over. A missing
  file is empty. In a run that seals its cookies the file is encrypted with the cookie key
  (spec/web/browser-security.md#R48):

  ```text
  file   = "edom-history 2" LF secret
  secret = "edom-secret" 0x01 generation(8 bytes BE) nonce(12) AES-256-GCM(ciphertext+tag)
  ```

  the plain text being a version 1 file as above, the key HMAC-SHA-256 of the label
  `edom secret file key 1` under the cookie key, the additional data the magic, the
  version, the purpose `history`, a NUL and the generation; the newest generation written
  is kept with the key, so an older copy is refused. Builds before 2026-11-24 read such a
  file as not UTF-8 and leave it as it is (R194). While a plain file is moved into the
  encrypted one, `history.plain.bak` (`0600`) beside it holds the plain text until a later
  run reads the encrypted file back; an encrypted file that does not open is renamed
  `history.unopened` (`.1`, `.2`, ...) and never written over
  (spec/web/browser-security.md#R48).
- **Blocker settings**: `<blocker dir>/state.sexp`, read once (at most 1 MiB):
  `(blocker (version 1) (enabled BOOL) (lists STR...) (allowed STR...) (rules ID...)
  (fetched (URL SECONDS)...))`. What is not understood is ignored; an unreadable file is
  as none. Lists' copies are in `<blocker dir>/lists/`.
- **Permissions**: `<web dir>/permissions`, `0600`, sealed (SEC-0066):
  `edom-permissions 1` then `allow TAB profile TAB origin TAB kind` lines, kind one of
  `camera microphone motion`, with `TAB top-origin` added for a grant given to a frame
  (R178); other lines are skipped; a wrong first line is no grants.
- **Extensions**: `<web dir>/extensions`, `0600`, sealed: `edom-web-extensions 1`, then
  `extension TAB id TAB team TAB unique-id TAB (private|-)` and
  `(grant|deny) TAB id TAB (permission|pattern) TAB what` lines; values containing a tab
  or line break are not written.
- **HTTPS hosts**: `<web dir>/https-hosts`, `0600`: `edom-https-hosts 2 SALT` (32 hex
  digits, random, made with the file) then `profile TAB digest` lines, the digest the
  SHA-256 of the salt, a line feed and the lowercased host, in hex; never `private`. A file
  of the first form (`edom-https-hosts 1`, `profile TAB host`) is read and written again in
  this one (spec/web/browser-security.md#R27).
- **Certificates**: `<web dir>/certificates`, sealed: comment lines starting `#`, then
  `profile TAB host TAB sha256-hex` lines; a line whose host is not local or whose
  fingerprint is not 64 characters is skipped.
- **Sealing** (SEC-0066): in the owner's run the permissions, extensions and certificates
  files carry a tag under a key derived from the cookie key; a file whose tag does not
  hold, or older than the last one written, is not used and what it granted is asked
  again. Until the host says the seal has come (`web_files_wait_for_seal`) these files are
  neither read nor written; grants meanwhile are kept and written when it comes.
- **Cookie jars**: `<web dir>/<profile>/cookies.jar`, `0600`:
  `"edom-jar" 0x02 generation(8 bytes BE) nonce(12) AES-256-GCM(ciphertext+tag)`, AAD the
  magic, version, purpose `cookies`, profile name and generation; the plain text is
  `edom cookies 1` and one tab-separated, escaped cookie a line. A jar that does not open,
  or is older than the last generation written, is renamed `cookies.jar.bad` and the
  profile starts empty. Version 1 jars are read once. A key that does not match
  `<web dir>/key-check` is refused. A jar over 64 MiB or that is not a plain file (a
  link) does not open (R172).
- **Site data** (WV-0059): `<web dir>/default/site-data.sealed`, then
  `"edom-site" 0x01 generation(8 bytes BE) salt(32)` and segments of 1 MiB of plain text
  each sealed with AES-256-GCM (STREAM: nonce = segment index, 4 bytes BE after 7 zero
  bytes, then 1 for the last segment else 0; AAD the header and the profile name; the key
  HMAC-SHA-256 of a label and the salt under a key derived from the cookie key). The plain
  stream is `edom site data 1` LF, then `D` or `F size bytes` entries with length-prefixed
  relative paths, parents first, then `E`; links and other kinds are left out; restored
  directories are `0700`, files `0600`. `Cookies` and `NetworkCache` are not archived.
  `<web dir>/default/site-data.live` is a sealed note that the live directory is in use.
  `site-data.sealed.bak.1` to `.bak.3` are the archives earlier seals replaced, newest
  first (R199). Unreadable archives: R173.
- **Downloads**: `~/Downloads` (`--downloads-dir`).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `page-error` | `This buffer does not show a web page` | a `web-*` command on a buffer that is not a web page |
| `page-error` | `Node <id> is not an element of a web page` | `web-click`, `web-focus`, `web-set-value` on another node |
| `page-error` | `Hints are for web pages` | hints elsewhere |
| `page-error` | `Nothing has been searched for in a page yet` | `web-find-next`/`-previous` first |
| `page-error` | `The page has no text to read yet` | `web-reader` before a mirror |
| `page-error` | `Not a web address: <location>` | `browse_in_new_buffer` of a non-http(s) URL |
| `page-error` | `Web pages are not shown in web views in this run` | `web-site-data` without a host |
| `page-error` | the network choke point's message | `web_open` of a refused URL |
| `bad-input` | `<command> takes a string, not ...`; `web-set-value takes a node id and a string`; `edom-do is click or focus, not ...`; `No profile "<name>"; ...`; `The private profile is never saved`; `<url> is not an http:, https: or file: URL`; `Give all or a number of days, not ...` | bad arguments |
| `history-error` | `The history in <file> was not read: ...`; `<url> is not in the history` | R87, §5 |
| `blocker-error` | `This buffer does not show a web page`; `The blocker is off for this run (--no-blocker, or no directory for its lists)`; `The blocker is off (blocker-mode turns it on)`; `There are no web views to block in`; `<url> names no site`; `The blocker is off for a domain above <site>; turn it on there` | blocker commands |

Echo-area messages that are not errors are given with their rules.

## 7. Security

- **Principal.** Commands act as their caller's principal; navigation of a view is put to
  the network choke point as the core's (`web_navigation`); the blocker fetches as the
  principal `blocker`. Enabling an extension, granting `always`, pinning a certificate and
  `web-extension-private` are owner-only prompts (SEC-0059).
- **The script's world.** The script runs in a content world of its own: a page's scripts
  cannot call `__edom` or post to the `edom` handler, so a page cannot forge its mirror.
  The hint overlay is in the page's DOM.
- **Untrusted input and its bounds.** Every message is parsed on the mirror thread and
  bounded: 8 MiB (bytes of UTF-8) a message and 20 000 items (core and script, R140),
  524 288 UTF-16 code units of text (script), 4000 items a patch; malformed messages are dropped (R33). A page cannot set `edom-id` (R32). Titles
  are cleaned and cut to 200 characters (R6); history titles to 300 (R84). A page's dialog
  text is one line of at most 300 characters (R110); its questions are rate-limited
  (R108). Strings sent to the page are escaped (R42).
- **Secrets stay in the page.** No value of a secret field, nor any field in `private`, is
  mirrored (R23); a hint's text never includes a field's value (R65); a secret field is not
  edited in a buffer (R112).
- **Navigation.** A page may not navigate its top level to `data:` (R11); HTTPS first with
  no fallback after a TLS failure or for a host seen over `https:` (R12, R13); certificates
  WebKit does not trust fail the navigation, except pins of local hosts (R139).
- **The local network guard** (`webview/src/guard.rs`, SEC-0070): every view of every
  profile gets a rule list that blocks subresources (scripts, styles, images, fonts,
  fetches, sockets, beacons, frames) of `http`, `https`, `ws`, `wss` URLs naming a local
  host unless the top-level page is on a local host; top-level navigations are never
  blocked; `webkit-extension:` resources are not matched.
- **Downloads** are quarantined (`com.apple.quarantine` = `0081;<seconds hex>;edom;`)
  before anything can open them, and their names cannot hide their type (R103).
- **Settings.** Every view: fraudulent website warnings on, scripts may not open windows
  automatically, not inspectable unless `--web-inspectable` (WV-0031).
- **Files of integrity** are sealed (§5). Cookies are encrypted at rest (§5).

### What each attacker cannot do (docs/threat-model.md)

- **A web page and its scripts** (WebKit's content process). It cannot: call `__edom`,
  post to the `edom` handler or read the script's world (content world, R19); set an
  element's `edom-id` (R32); make a message the core takes over 8 MiB or 20 000 items
  (R30, R140), nor grow its mirror past 20 000 nodes by patches (R146), nor queue more
  than 32 MiB for the mirror thread (R147); navigate its top level to `data:` or a non-web
  scheme, open a window on any `about:` URL but `about:blank`, or open a window without a
  click or a key (R11, R17); reach a local host from a public page (guard, fail closed,
  R164); name its buffer, the mode line, a history entry or a dialog with more than 201
  characters or with format characters (R6, R84, R145, R150); ask more than 3 queued or 5
  questions in 10 s, or ask while no window shows it (R108), nor flood `*Messages*` with
  refusals (R151); have a permission or a file granted by anything but the owner's typed
  key (R152); receive a secret field's value through the mirror, a hint or a field buffer
  (R23, R65, R112); start more than 5 downloads in 10 s or 3 at once, or leave an
  unquarantined file or a file whose name hides its type (R103, R154, R155); grow the
  history file past what its reader takes (R161); have the keyboard while a prompt is
  open, or see a kept key (R62, R170); make edom reload it after its process crashed
  (R165); have an id of its old document act on its new one (R174); take the keyboard by
  moving the focus after the owner's click (R175); keep the history from being written or
  fill it by script moves (R176, R177); use an `always` grant out of sight or as a frame of
  another site (R178); make a message the core drops by length, or a copy of one on the
  main thread (R181, R182); nest its mirror, or the reader's HTML, deep enough to overflow
  a stack (R183, R184); lead the owner from the reader to a `data:` or `file:` URL (R185);
  write into a window it opens before the guard is there (R189); show an uncut or
  disguised text through a hint or a field's label (R190, R145).
- **A web extension** (enabled by the owner, R134). It cannot: run before the owner's
  `y`, nor after its team changed (R134); open a page in a scheme other than `http(s)`
  through the choke point, `about:blank` or its own pages (R137); navigate a page's top
  level to `webkit-extension:` outside its own pages (R11); ask more than 3 queued or 5
  questions in 10 s, nor have one answered but by the owner's key (R158); open more than
  10 buffers in 10 s, or switch or close a buffer while a prompt is open (R159); show a
  badge over 16 characters or with format characters (R160); run in `private` without
  `web-extension-private` (R135); show its popup, and take the keyboard, without the
  owner's `web-extension-popup` (R179).
- **A guarded package and remote control's `eval`.** They cannot read a `private` page's
  mirror, URL, title or field buffers (R187).
- **A filter list's server** (fetched over the choke point as `blocker`). It cannot: make
  edom fetch outside the list's own directory (R119), make a copy over 64 MiB or follow
  more than 16 includes (R162), make WebKit compile a rule that blocks more than its
  filter says (R121), or hold a compile past 120 s (R163).
- **Another local process** (out of scope by the threat model, narrowed here): it cannot
  read the cookie jars or site data at rest (AES-256-GCM under the Keychain key, §5), have
  an older jar, archive, permissions, extensions or certificates file taken (generations
  and seals, §5, R172, R173), nor reach a page's script: links it sends are
  `spec/shell/app.md`'s (SEC-0079).

## 8. Performance

- **Mirror updates.** Parsing and building happen on the mirror thread; the editor's thread
  copies the string and applies the built result. A patch's cost on the editor's thread
  grows with the patch, not with the page (R36). `MirrorStats::{last,max,total}_apply`
  record the time; measured by `shell/tests/web.rs::measurements` (windowed). No bound is
  checked by a test.
- **The URL prompt** matches on its own thread; `core/tests/history.rs::ten_thousand_pages_keep_the_prompt_responsive` checks that 10 000 entries keep it responsive.
- **The blocker** fetches, converts and writes on its own thread and compiles in a process
  of its own (R132); `core/tests/blocker.rs::nothing_waits_for_a_slow_list` checks a slow
  list holds nothing up. Only the settings file (at most 1 MiB) is read on the editor's
  thread.
- **The history file** is written on its own thread.
- **The script's own cost** is reported by `__edom.report()` (`web_script_report`).
- **Editor thread per poll.** Applying a page's built messages in one `poll_background`
  is at most one snapshot (≤ 20 000 nodes attached, the old mirror dropped off the thread)
  and the patches after it (R147), each patch's cost linear in its parts. Unchecked by a
  test.
- **Editor thread per download.** `free_name` looks at most 10 000 names (`stat`) on the
  editor thread before taking a name with the time in it (R103). Unchecked.
- **Questions.** A refused question costs the editor thread O(1) and at most one message
  per page per 10 s (R151).

## 9. Conformance

Tests are in `core/tests/web.rs` unless a path is given. `shell/tests/web.rs` tests are
windowed (WV-0058): they run with a real WKWebView and are not part of a headless CI run.

| Rule | Test |
|---|---|
| R1 | `without_a_web_host_a_page_is_fetched_and_rendered_here`, `with_a_web_host_a_page_is_the_hosts_to_show`, `a_file_is_still_rendered_here_in_a_buffer_of_its_own` |
| R2 | `with_a_web_host_a_page_is_the_hosts_to_show`, `a_web_page_is_in_xwidget_webkit_mode_and_a_rendered_one_in_eww_mode`. The refusal is unchecked. |
| R3 | `with_a_web_host_a_page_is_the_hosts_to_show` |
| R4 | `killing_the_buffer_closes_the_view` |
| R5, R6 | `loading_shows_in_the_page_and_the_title_names_the_buffer`; `shell/tests/web.rs::history_reload_stop_and_buffers_follow_the_web_view`. Title cleaning: unchecked here (SEC-0101 tests elsewhere). |
| R7 | `the_views_history_is_the_history_and_back_and_forward_ask_the_view` |
| R8, R9 | `loading_shows_in_the_page_and_the_title_names_the_buffer` (Failed); `a_page_whose_process_ended_gives_the_keyboard_back_and_others_are_ignored` (Terminated) |
| R10 | `a_page_whose_process_ended_gives_the_keyboard_back_and_others_are_ignored` (events of another buffer). The `*Messages*` rule for `private` is unchecked. |
| R11 | `every_navigation_of_a_view_passes_the_check`; `core/tests/web_bar.rs::a_page_may_not_navigate_its_top_level_to_a_data_url`; `core/tests/web_extensions.rs::an_extensions_new_tab_is_a_page_buffer_and_its_own_pages_are_not_mirrored` |
| R12, R13 | `core/tests/web_bar.rs::a_link_to_http_is_loaded_over_https_first_and_asks_before_http`, `a_host_typed_without_a_scheme_is_tried_over_https_then_http`, `a_typed_http_url_asks_before_plain_http_and_the_yes_lasts_the_run`, `a_private_page_redirected_to_http_is_refused`, `http_on_the_home_network_is_not_upgraded` (seen failing first: no question, the TLS failure refused, the connection failure loaded `http:`); `shell/tests/web.rs::the_bar_shows_real_progress_and_security_and_https_first_falls_back_to_http` (a local host, no question) |
| R14 | `core/tests/web_bar.rs::a_host_seen_over_https_is_never_downgraded` |
| R15 | `core/tests/web_bar.rs::the_indicator_follows_what_the_view_says_of_each_document`, `a_page_over_http_is_not_secure_and_https_without_a_chain_is_not_claimed`, `progress_shows_while_a_load_is_under_way_and_history_says_where_it_goes`, `page_info_shows_the_url_and_the_certificate` |
| R16 | `command_click_opens_a_link_in_a_new_buffer` |
| R17, R18 | `core/tests/web_ask.rs::a_window_a_page_opens_is_a_page_of_its_own_next_to_its_opener`; `shell/tests/web.rs::a_window_a_page_opens_gets_a_buffer_and_the_opener_stays` |
| R19–R29 | `messages_recorded_from_the_real_script_build_the_mirror` (recorded in a WKWebView); `shell/tests/web.rs::a_page_loads_in_the_web_view_and_is_mirrored`, `hints_links_and_find_work_on_a_page_that_changes`, `a_page_that_changes_its_url_without_loading_and_never_rests`. The exact bounds and pace of R24, R25, R27 and R29 are unchecked. |
| R23 | `shell/tests/web.rs::secrets_in_forms_stay_in_the_page` |
| R30 | unchecked |
| R24 (the core's side), R140 | `core/src/web.rs::tests::a_message_of_more_items_than_the_bound_is_dropped` |
| R141 | `a_document_named_in_the_same_millisecond_is_older_once_replaced` |
| R142, R9 (`Found(false)`) | `a_failed_find_names_the_text_it_was_for`, `find_uses_the_views_own_find` |
| R130, R143 | `core/tests/blocker.rs::the_mode_line_says_what_the_blocker_does_for_the_page`, `the_site_command_toggles_the_allowlist_and_reloads_the_page` |
| §3 blocker keys | `core/tests/blocker.rs::the_site_command_toggles_the_allowlist_and_reloads_the_page` |
| §3 `web-extension-popup` keys | `core/tests/web_extensions.rs::the_popup_has_the_keyboard_until_esc` |
| R31, R35 | `a_snapshot_becomes_mirrored_nodes_under_the_buffer_and_its_text` |
| R32 | `core/src/web.rs::tests::items_decode_to_trees`, `elements_left_open_are_closed_and_bad_items_refused`, `a_page_cannot_claim_an_id` |
| R33, R34, R37 | `what_the_mirror_cannot_place_is_dropped_and_asked_for_again`, `a_later_document_replaces_the_mirror` |
| R34 | `a_document_named_in_the_same_millisecond_is_older_once_replaced` |
| R36 | `a_patch_replaces_one_subtree_and_leaves_the_other_nodes_as_they_were`, `after_a_patch_places_in_the_text_and_nodes_of_the_tree_still_agree`, `a_mirror_edited_here_is_started_over_by_the_next_patch`, `core/src/web.rs::tests::removing_an_element_forgets_the_places_of_those_below_it` |
| R38 | `the_text_of_a_mirrored_page_is_not_buffers_of_the_workspace_or_the_session`. The undo log is unchecked here. |
| R39 | unchecked |
| R40 | `commands_act_on_mirrored_nodes_by_id` |
| R41 | `core/tests/history.rs::a_page_a_script_moves_is_a_visit` |
| R42 | `core/src/web.rs::tests::strings_for_scripts_are_escaped` |
| R43 | `commands_act_on_mirrored_nodes_by_id`; `tests/integration/tests/web.rs::a_lisp_command_reads_a_live_page_through_the_tree_and_asks_the_page_to_act`; `shell/tests/web.rs::lisp_commands_read_and_change_a_live_page_through_the_tree` |
| R44 | `operations_on_mirrored_elements_are_requests_to_the_page`, `acting_on_a_page_from_a_batch_needs_an_external_command`; `tests/integration/tests/web.rs::zap_element_on_a_live_page_asks_the_page_to_remove_its_element` |
| R45 | `links_are_walked_through_the_mirror_and_followed_by_the_page` |
| R46, R49, R50, R53–R56 | `insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back` |
| R47, R48 | `a_text_field_the_user_focused_gets_the_keyboard_and_loses_it_with_the_focus`, `with_evil_off_a_focused_field_has_the_keyboard_until_escape`. The 1000 ms window is unchecked. |
| R51 | `insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back` (`type`); `RET` is unchecked. `core/tests/input_method.rs` covers composing. |
| R52 | `passthrough_gives_the_page_every_key_but_shift_escape` |
| R57 | unchecked (script) |
| R58 | `insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back`, `reload_keys_work_in_every_state_and_shift_reloads_from_the_server`, `command_c_x_v_y_a_are_the_edit_menu_on_a_page` |
| R59 | `shell/tests/web.rs::real_key_presses_reach_edom_first_and_the_page_in_insert_state`, `the_keyboard_goes_to_the_page_in_insert_state_and_comes_back`. `HostKeepingFocus` in the app and WV-0063 (PDF and other native views) are unchecked. |
| R60 | `with_key_releases_j_and_k_scroll_for_as_long_as_they_are_held`, `scrolling_commands_scroll_the_view` |
| R61 | `insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back` (ESC); `a_page_whose_process_ended_gives_the_keyboard_back_and_others_are_ignored` (Terminated). On `Committed`: unchecked. |
| R62 | `a_prompt_has_the_keyboard_while_it_is_open` |
| R63–R70 | `hints_label_what_the_page_reports_and_a_label_follows`; label drawing (R64, R65) via `shell/tests/web.rs::hints_links_and_find_work_on_a_page_that_changes` |
| R71 | `capital_f_opens_a_link_in_a_new_buffer_and_the_page_stays` |
| R72, R78 | `m_puts_the_pages_cursor_at_a_mark_without_clicking_or_selecting`, `without_a_cursor_in_view_visual_state_asks_where_with_marks` |
| R73 | `find_uses_the_views_own_find`, `a_failed_find_names_the_text_it_was_for` |
| R74, R75 | `scrolling_commands_scroll_the_view`, `d_and_u_scroll_half_a_screen_and_start_no_operator`; `shell/tests/web.rs::text_is_selected_with_the_keyboard_and_keys_scroll_the_page`. The glide formula is unchecked. |
| R76 | `zoom_is_the_page_buffers_and_is_asked_of_the_view` |
| R77, R79 | `visual_state_on_a_web_page_moves_the_pages_selection`; `shell/tests/web.rs::text_is_selected_with_the_keyboard_and_keys_scroll_the_page`, `paragraphs_move_a_pages_cursor` |
| R80 | `command_c_x_v_y_a_are_the_edit_menu_on_a_page`, `s_x_on_a_page_is_m_x_or_copies_the_selection` |
| R81 | `the_url_and_the_text_of_the_page_can_be_yanked` |
| R82 | `core/tests/history.rs::pages_of_the_default_profile_are_recorded_with_their_title_and_visits`, `private_pages_and_files_are_never_recorded` |
| R83 | `core/tests/history.rs::urls_lose_query_fragment_and_password_but_searches_keep_theirs_when_asked`; `core/src/history/mod.rs::tests::search_pages_are_known_by_scheme_host_and_path` |
| R84 | `core/src/history/mod.rs::tests::titles_lose_their_control_characters` |
| R85 | `core/src/history/mod.rs::tests::frecency_grows_with_visits_and_halves_in_thirty_days` |
| R86 | `core/tests/history.rs::past_the_most_kept_the_least_wanted_pages_go` |
| R87 | `core/tests/history.rs::entries_are_deleted_and_the_history_cleared_after_a_yes` |
| R88 | `core/tests/history.rs::history_off_records_nothing_and_keeps_what_there_is` |
| R89 | `core/tests/history.rs::what_is_typed_comes_first_and_ret_does_what_it_did`, edom-bookmark's the_typed_candidate_says_what_it_is, `an_open_page_is_switched_to`, `a_prompt_from_a_private_page_shows_the_history_but_records_nothing`, `core/tests/history.rs::a_pages_prompt_starts_with_its_address_and_a_new_buffers_is_empty` |
| R90 | `core/tests/history.rs::words_match_in_any_order_and_as_initials`, edom-bookmark's frequent_and_recent_pages_rank_first_and_bookmarks_a_little_higher, `tab_puts_the_best_match_into_the_input`; `core/src/history/prompt.rs::tests::urls_are_matched_without_scheme_and_www`, `words_match_in_any_order_in_the_url_or_the_title`, `the_start_of_a_url_does_better_than_its_middle` |
| R91 | `core/tests/history.rs::browse_history_opens_a_page_and_forgets_one_with_c_dot_d`, `an_open_page_is_switched_to` |
| R92 | edom-bookmark's frequent_and_recent_pages_rank_first_and_bookmarks_a_little_higher (candidates); keywords: `core/tests/web_bar.rs::words_are_searched_with_the_default_engine_and_hosts_are_opened` in part. `%S` is unchecked. |
| R93 | `core/tests/web_profile.rs::a_page_opens_in_the_profile_asked_for`, `the_profile_prompt_then_the_url_prompt`; `core/tests/web.rs::browse_url_new_buffer_opens_beside_the_page` |
| R94 | `core/tests/web_profile.rs::switching_a_page_to_another_profile_reloads_it_there` |
| R95 | `core/tests/web_profile.rs::the_session_keeps_no_private_page_and_old_profiles_come_back_as_default` |
| R96 | `core/tests/web_profile.rs::which_profiles_are_saved` |
| R97 | `shell/tests/web.rs::profiles_keep_their_cookies_apart`, `cookies_are_kept_sealed_between_runs`; `webview/src/jar.rs` unit tests. The delays (750 ms, 3 s) are unchecked. |
| R98 | `shell/tests/web.rs::site_data_is_kept_sealed_between_runs`, `site_data_written_just_before_a_quit_is_there_after_a_restart`, `site_data_written_seconds_before_a_quit_and_in_a_restored_store_is_kept`; `shell/src/cookies.rs::tests::only_the_default_profile_keeps_site_data`; `webview/src/sitedata.rs` unit tests |
| R99 | `core/tests/web_profile.rs::site_data_is_listed_by_profile`, `clearing_one_site_or_a_profile`, `without_web_views_there_is_no_site_data` |
| R100–R102, R104 | `shell/tests/web.rs::attachments_and_a_captured_pdf_are_downloaded`; `core/src/web/download.rs::tests::a_download_says_whether_it_is_a_pdf`. Keeping without a directory and the 16 tries are unchecked headless. |
| R103 | `core/src/web/download.rs::tests::a_free_name_is_never_one_that_exists`, `names_are_kept_inside_the_directory` |
| R105 | unchecked |
| R106–R110 | `core/tests/web_ask.rs::the_camera_is_refused_unless_the_owner_says_yes`, `questions_wait_their_turn_and_dialogs_show_the_origin`, `a_question_waits_for_another_prompt_and_a_closed_page_s_are_refused`, `an_upload_is_one_file_the_owner_names`, `an_upload_prompt_completes_files_as_find_file_does`, `a_page_cannot_flood_the_minibuffer_nor_ask_out_of_sight`; `core/src/web/ask.rs::tests::what_a_page_says_is_one_short_line`; `shell/tests/web.rs::dialogs_uploads_and_permissions_are_asked_in_the_minibuffer` |
| R111 | `core/tests/web_ask.rs::always_is_kept_per_profile_and_origin_in_a_private_file_and_can_be_taken_back`, `a_private_page_s_grant_lasts_for_the_run` |
| R112 | `c_g_in_a_field_edits_it_in_a_buffer_and_c_c_c_c_writes_it_back`, `a_field_that_is_gone_or_a_page_that_navigated_keeps_the_buffer`, `password_and_other_secret_fields_are_not_edited`, `a_field_of_a_private_page_is_edited_and_kept_nowhere`; `shell/tests/web.rs::c_g_edits_a_field_in_a_buffer_and_writes_it_back` |
| R113 | `the_reader_writes_the_article_without_the_pages_navigation_and_forms` |
| R114 | `engine/tests/web_surfaces.rs::the_reader_is_the_article_in_a_buffer_the_engine_draws` |
| R115 | `engine/tests/browse.rs::file_urls_are_read_through_the_file_system` |
| R116, R118 | `core/tests/blocker.rs::the_first_run_fetches_the_lists_converts_them_and_gives_the_host_the_rules`, `an_old_copy_is_fetched_again_and_kept_if_that_fails`, `a_fresh_copy_is_not_fetched_but_update_fetches_everything`, `without_a_directory_or_a_host_with_web_views_the_blocker_does_nothing`; `shell/tests/web.rs::the_blocker_blocks_requests_and_hides_elements_in_the_web_view` |
| R117 | `core/tests/blocker.rs::the_lists_are_set_by_a_command_and_reported_by_another` |
| R119 | `core/tests/blocker.rs::a_list_brings_the_lists_it_includes`. The SEC-0102 refusals are unchecked. |
| R120 | `core/src/blocker/convert/tests.rs::directives_choose_the_lines_in_force` |
| R121, R122 | `core/src/blocker/convert/tests.rs::the_grammar_check_refuses_what_webkit_refuses`, `patterns_become_url_filters`, `url_filters_match_what_the_patterns_match`, `a_plain_filter_blocks_everything_but_the_page_itself`, `options_become_trigger_fields`, `domains_become_conditions`, `what_cannot_be_converted_is_skipped_and_counted`, `badfilter_disables_the_filter_it_repeats`, `selectors_that_are_not_css_are_skipped`, `a_dollar_in_a_pattern_is_not_taken_for_options`, `a_hash_in_a_blocking_filter_is_not_a_hiding_filter`; `shell/tests/web.rs::webkit_takes_the_local_network_rule_list` |
| R123 | `core/src/blocker/convert/tests.rs::exceptions_come_after_what_they_exempt`, `page_exceptions_name_the_page_by_domain_or_address`, `hiding_rules_and_their_exceptions_are_a_list_of_their_own`, `many_selectors_are_split_over_rules`, `a_selector_that_webkit_may_not_parse_gets_a_rule_of_its_own`, `rules_over_the_limit_go_to_more_lists_each_with_the_exceptions`, `exceptions_that_would_fill_a_list_alone_are_cut_and_counted` |
| R124 | `core/src/blocker/convert/tests.rs::the_id_of_a_list_follows_its_content`; `core/tests/blocker.rs::the_second_run_uses_the_copies_and_the_same_rule_lists` |
| R125 | `core/tests/blocker.rs::a_result_that_is_no_longer_wanted_is_dropped` |
| R126 | `core/tests/blocker.rs::the_next_run_asks_for_the_last_runs_rule_lists_before_it_converts` |
| R127, R128 | `core/tests/blocker.rs::the_allowlist_decides_per_site_and_is_remembered`, `the_site_command_toggles_the_allowlist_and_reloads_the_page` |
| R129 | `core/tests/blocker.rs::the_switch_takes_the_rules_away_and_brings_them_back` |
| R131 | `core/tests/blocker.rs::the_lists_are_set_by_a_command_and_reported_by_another` |
| R132 | `shell/tests/web.rs::the_blocker_blocks_requests_and_hides_elements_in_the_web_view` (indirectly). Exit codes are unchecked. |
| R133–R138 | `core/tests/web_extensions.rs::an_extension_is_enabled_only_by_the_owners_yes_and_its_signature_is_checked`, `an_enabled_extension_starts_again_next_run_unless_its_team_changed`, `page_buffers_are_tabs_the_shown_one_active`, `an_extensions_new_tab_is_a_page_buffer_and_its_own_pages_are_not_mirrored`, `what_an_extension_asks_for_later_is_asked_once_and_remembered`, `private_pages_get_an_extension_only_when_the_owner_allows_it`, `the_popup_has_the_keyboard_until_esc`, `the_extensions_file_is_used_only_as_edom_sealed_it`, `the_extensions_file_waits_for_the_seal`, `the_permissions_file_is_used_only_as_edom_sealed_it`; `shell/tests/web.rs::a_safari_web_extension_runs_in_the_pages_once_enabled`; `webview/src/mac.rs::a_signature_must_be_valid_and_name_a_team` |
| R139 | `core/tests/web_bar.rs::the_owner_pins_a_local_hosts_certificate_with_a_typed_key`, `a_public_host_is_never_offered_a_pin`; `core/src/web/certs.rs::tests::only_local_hosts_may_be_pinned` |
| §5 history file | `core/tests/history.rs::the_history_file_is_private_written_atomically_and_read_back`, `a_history_file_that_cannot_be_read_is_not_written_over`, `the_writer_writes_through_the_file_system_with_mode_0600`; `core/src/history/mod.rs::tests::the_file_reads_back_what_was_written`, `a_newer_file_or_another_file_is_not_read` |
| §5 jars | `webview/src/jar.rs::tests::*` (15 tests), `webview/src/legacy.rs::tests::*` |
| §7 guard | `webview/src/guard.rs::tests::*`; `shell/tests/web.rs::webkit_takes_the_local_network_rule_list` |
| §7 quarantine | `webview/src/mac.rs::quarantine_tests::a_download_is_quarantined` |
| R144 | unchecked |
| R145 | `core/src/unicode.rs::shown_name_tests::a_title_loses_what_disguises_it_and_is_cut` (the cleaning), `core/tests/web.rs::a_committed_page_is_named_after_at_most_200_characters_of_its_url` (the URL as a buffer name) |
| R146 | unchecked (needs a page script's patches; `Editor::web_patch` drops one past the bound) |
| R147 | unchecked (needs a page script's messages; `web_message`'s bound and `web_poll`'s superseded snapshots) |
| R148 | unchecked (`Editor::web_ask_resync`) |
| R149 | unchecked |
| R150 | `core/src/web/ask.rs::tests::what_a_page_says_is_one_short_line` (control characters and length only); format characters and the default text are unchecked |
| R151 | `core/tests/web_ask.rs::of_a_pages_questions_refused_at_once_only_the_first_says_so` |
| R152 | `core/tests/web_ask.rs::only_the_owners_typed_keys_answer_a_permission_or_upload_question` (owner-only; the delay is SEC-0086's, checked for every owner-only prompt) |
| R153 | `core/tests/web_ask.rs::a_question_waits_for_another_prompt_and_a_closed_page_s_are_refused`, `a_pages_questions_are_forgotten_and_refused_when_it_goes` |
| R154 | unchecked |
| R155 | unchecked (only success: `webview/src/mac.rs::quarantine_tests::a_download_is_quarantined`; the failure path needs a file system that refuses the attribute) |
| R156 | unchecked |
| R157 | unchecked |
| R158 | `core/tests/web_extensions.rs::an_extension_is_bounded_in_its_questions_and_pages` (the 3 queued behind the one asked; the 5 in 10 s unchecked) |
| R159 | `core/tests/web_extensions.rs::an_extension_is_bounded_in_its_questions_and_pages` |
| R160 | unchecked |
| R161 | `core/src/history/mod.rs::tests::a_long_url_is_not_kept_and_the_file_written_is_one_the_reader_takes` |
| R162 | unchecked |
| R163 | unchecked |
| R164 | `webview/src/guard.rs::tests::without_the_guard_only_local_pages_load` (which loads pass; the store and WebKit's refusal need the windowed tests) |
| R165 | `a_page_whose_process_ended_gives_the_keyboard_back_and_others_are_ignored` (no reload); answering held questions and decisions is unchecked |
| R166 | unchecked (needs a panic on the mirror thread; `Editor::web_mirror_restart`) |
| R167 | unchecked (the private log's count is restored on unwinding, `Editor::for_page`; the shell's batch is not) |
| R168 | `a_later_document_replaces_the_mirror`, `a_document_named_in_the_same_millisecond_is_older_once_replaced`, `what_the_mirror_cannot_place_is_dropped_and_asked_for_again` |
| R169 | `insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back`, `passthrough_gives_the_page_every_key_but_shift_escape`, `with_evil_off_a_focused_field_has_the_keyboard_until_escape`, `a_text_field_the_user_focused_gets_the_keyboard_and_loses_it_with_the_focus`, `a_page_whose_process_ended_gives_the_keyboard_back_and_others_are_ignored`; the table as a whole is unchecked |
| R170 | `shell/tests/web.rs::real_key_presses_reach_edom_first_and_the_page_in_insert_state`, `the_keyboard_goes_to_the_page_in_insert_state_and_comes_back` (windowed, presses only); releases and PDF views are unchecked |
| R171 | unchecked |
| R172 | `webview/src/jar.rs::tests::a_tampered_jar_is_set_aside_not_overwritten`, `an_older_copy_of_a_jar_is_refused` (set aside on a format error), `a_second_jar_set_aside_keeps_the_first` (numbering); the I/O error (`shell/src/cookies.rs`, `unread`) and the size bound are unchecked |
| R173 | `webview/src/sitedata.rs::tests::a_changed_archive_is_refused_and_kept_aside`, `another_key_or_profile_does_not_open_it`, `an_older_archive_put_back_is_refused`, `a_crashed_runs_live_directory_is_sealed_again_and_kept`, `a_live_directory_without_the_note_is_removed`, `paths_that_leave_the_directory_are_refused` |
| R174 | `an_id_of_the_last_document_never_acts_on_the_next` (the core; the script's refusal is unchecked) |
| R175 | unchecked (script, windowed; D25 resolved in `edom.js`) |
| R176 | `core/src/history/mod.rs::tests::changes_that_never_stop_are_written_within_the_most_wait` |
| R177 | `core/tests/history.rs::a_page_records_at_most_twenty_script_moves_per_document` |
| R178 | `core/tests/web_ask.rs::always_is_kept_per_profile_and_origin_in_a_private_file_and_can_be_taken_back` (out of sight); frames by top-level origin unchecked (D28) |
| R179 | `core/tests/web_extensions.rs::the_popup_has_the_keyboard_until_esc` (the core; the host's completion handler unchecked) |
| R180 | unchecked (D30) |
| R181 | unchecked (script; D31 resolved in `edom.js`) |
| R182 | unchecked (windowed; D31 resolved in `webview/src/mac.rs`) |
| R183 | `a_snapshot_nested_deeper_than_the_bound_is_dropped`; `core/src/web.rs::tests::items_nested_deeper_than_the_bound_are_refused`; `core/tests/web.rs::a_patch_that_would_nest_the_mirror_deeper_than_the_bound_is_dropped` (seen failing first: the patch was applied, SEC-0178); the script is unchecked (D32) |
| R184 | `engine/src/html.rs::tests::a_document_of_any_depth_nests_at_most_512_elements_and_keeps_its_text` |
| R185 | `the_reader_keeps_only_web_addresses_as_links` |
| R186 | `core/tests/web_ask.rs::a_private_pages_questions_and_links_stay_out_of_messages` (downloads and PDF captures unchecked) |
| R187 | `core/tests/web_security.rs::a_guarded_package_reads_a_page_only_with_a_grant_for_its_site` |
| R188 | unchecked (windowed; rules unsure, D36) |
| R189 | unchecked (windowed; D37) |
| R191 | `core/tests/web_security.rs::a_download_kept_on_another_volume_is_copied_under_the_name_it_took` |
| R195 | `core/tests/web_security.rs::a_download_kept_on_another_volume_is_copied_under_the_name_it_took` (the copy off the editor's thread; the start's sweep of `.part` files unchecked, D43) |
| R196 | `core/tests/web_security.rs::a_copy_that_fails_keeps_the_download` |
| R197 | `core/tests/web_security.rs::a_quit_counts_copies_under_way` (the question and a quit that goes on; the start's removal of an empty name beside a `.part` is not built, D45) |
| R198 | `webview/src/sitedata.rs::tests::a_quit_waits_for_the_files_to_hold_still`, `files_that_never_hold_still_are_kept_for_the_next_start`; `shell/tests/web.rs::site_data_written_just_before_a_quit_is_there_after_a_restart`, `site_data_written_seconds_before_a_quit_and_in_a_restored_store_is_kept`, `a_page_writing_until_the_quit_keeps_what_it_wrote` (windowed) |
| R199 | `webview/src/sitedata.rs::tests::each_seal_keeps_the_archive_it_replaces`, `a_backup_is_restored_as_the_newest_archive`, `files_that_never_hold_still_are_kept_for_the_next_start`; `core/tests/web_profile.rs::restoring_site_data_from_an_earlier_copy` |
| R202 | `webview/src/sitedata.rs::tests::forgetting_a_profile_forgets_its_backups`, `core/tests/web_profile.rs::clearing_site_data_reaches_or_names_the_earlier_copies` |
| R203 | `webview/src/sitedata.rs::tests::backups_outlast_restarts`, `each_seal_keeps_the_archive_it_replaces` |
| R205 | `core/tests/history.rs::a_failed_rewrite_never_removes_a_set_aside_history` (the kept file; the one-file-per-command bound and the mark's removal after a full restore unchecked) |
| R206 | `tests/integration/tests/boundary.rs::remote_control_clears_nothing_that_cannot_come_back` |
| R200 | `webview/src/sitedata.rs::tests::a_quit_waits_for_the_files_to_hold_still`, `files_that_never_hold_still_are_kept_for_the_next_start`; `shell/tests/web.rs::site_data_written_just_before_a_quit_is_there_after_a_restart`, `site_data_written_seconds_before_a_quit_and_in_a_restored_store_is_kept`, `a_page_writing_until_the_quit_keeps_what_it_wrote` (windowed) |
| R192 | `core/src/history/mod.rs::tests::a_newer_file_or_another_file_is_not_read` (`clamp_visit_times`) |
| R190 | `a_hints_text_is_shown_cut_and_cleaned` (the hints' messages; the field buffer's name unchecked) |

Unchecked, in short: R10's `*Messages*` rule, R30, R39, R57, R105; the script's numeric
bounds and timings (R24, R25, R27, R28, R29, R48's 1000 ms, R75); WV-0063 and
`HostKeepingFocus` in the real app (R59); R61 on `Committed`; `RET` through `web-pass-key`
(R51); SEC-0102's include refusals (R119); the cookie save and quit delays (R97); the compile
process's exit codes (R132). Of the hardening rules R144 to R173, 19 are unchecked (R144,
R146 to R149, R151, R154 to R163, R166, R167, R171) and R145, R150, R153, R164, R165,
R169, R170 and R172 are checked only in part. Of the second pass's rules R174 to R190, R175,
R180, R181, R182, R187, R188 and R189 are unchecked and R174, R178, R179, R183, R186 and R190
are checked only in part (third round, 2026-11-22). Of the third pass's rules, R191 is
unchecked (D39). The fourth pass's R193 and R194 are unchecked; a headless test can check
R193's question (a `Downloaded` event, then `save-buffers-kill-terminal`) and R194 for
the HTTPS hosts (a file `edom-https-hosts 3`, a visit, the file unchanged) and the
cookie jar's reader (`webview/src/jar.rs`, a jar of version 3).

### Tests to tag

None: every test the table cites carries its `spec:` comment.

Round 5 (2026-11-22): R193 `core/tests/web_security.rs::a_quit_counts_the_downloads_that_wait`; R194 `webview/src/jar.rs::tests::a_newer_builds_jar_is_left_as_it_is`; R194 `core/tests/web_bar.rs::a_newer_builds_https_hosts_file_is_left_as_it_is`.

Sixth pass (2026-11-23): R196 and R197 were untested (round 6 tests them, see the table);
`core/tests/web_security.rs::a_download_kept_on_another_volume_is_copied_under_the_name_it_took`
covers only a copy that succeeds.

Ninth pass (2026-11-24): R204: `shell/src/cookies.rs::tests::clearing_a_profile_whose_site_data_is_not_in_place_removes_the_sealed_copies`
(the sealed copies go; `ClearSiteData` through `WebHost` is still to do, D52). R202's tests do not send
`ClearSiteData` through `WebHost`; R152's and R187's do not cross the Lisp host or the
remote-control socket (D52).

Eighth pass (2026-11-24): R201 is untested (D46); R202 and R203 were tested in round 8. R198's tests
end every view before the seal; none schedules a cookie save before the quit and lets it
fall due while the seal runs (D46), and none closes a page whose `pagehide` handler writes
(D49).

## 10. Divergences

- **D8 (R152).** Resolved (security round 2): the permission and upload prompts are
  owner-only (`core/src/web/ask.rs`).
- **D10 (R154).** No rate or count bound on downloads (`webview/src/mac.rs:651-708`,
  `download_started`); a page can start downloads without a key or click by navigating
  to attachments.
- **D11 (R155).** Resolved (security round 2): a download, or a PDF the host downloads,
  that cannot be quarantined is removed and reported failed ("it could not be
  quarantined: WHY").
- **D12 (R156).** The host's temporary name is cut to 200 characters, not bytes
  (`webview/src/mac.rs:230`): a name of 200 four-byte characters is 800 bytes, the file
  system refuses it, and the download fails as `it had nowhere to go`. `free_name` adds up
  to about 30 bytes to a 240-byte name (`core/src/web/download.rs:286-298`).
- **D13** Resolved (leftovers): an extension queues at most 3 questions and asks 5 in 10 s, opens 10 pages in 10 s, each refusal said once a window, and its tab actions are ignored under an open prompt (`Rate`, `core/src/web/extensions.rs`); `core/tests/web_extensions.rs::an_extension_is_bounded_in_its_questions_and_pages`.
- **D16 (R162).** Includes are not counted and their total is not bounded
  (`core/src/blocker/mod.rs:363-389`); a copy over 64 MiB is written, then refused by the
  reader (`core/src/blocker/mod.rs:411`).
- **D17 (R163).** The compiler process is waited for with no timeout
  (`webview/src/mac.rs:3195-3227`, `wait_with_output`).
- **D18 (R164).** Resolved in the code (third round, 2026-11-22), unverified in a window: the shell asks `WebViews::refused_without_guard` of every navigation policy before the core (`shell/src/web.rs`), so links, redirects, script navigations, back and forward, reloads and windows fail closed as `load` does. As found, reopened (second pass): `WebViews::load` refuses a non-local URL when
  the guard failed (`webview/src/mac.rs:1725-1735`), but nothing else does: the navigation
  policy (`web_navigation`, `core/src/web.rs:1179-1235`, and the shell's
  `Event::Policy`, `shell/src/web.rs:693-715`) does not know the guard failed, so a link,
  redirect, script navigation, back and forward, reload or window a local page starts
  loads a public page with no guard. R164 says no view loads such a page.
- **D19 (R165).** Policies and questions the host holds for a view are answered only when
  the view is destroyed (`webview/src/mac.rs`, `WebViews::destroy`), not on `Terminated`.
- **D21 (R167).** `for_page` now restores the private count on unwinding. The shell's
  pump still takes the whole batch (`shell/src/web.rs:671-676`): a panic on one event loses
  the rest of the batch, and their WebKit handlers wait until the view is destroyed.
- **D22 (R172).** A jar not read for an I/O error is no longer saved over
  (`shell/src/cookies.rs`, `unread`), a second jar set aside is `cookies.jar.bad.1`
  (`webview/src/jar.rs`, `free_aside`), and `save` refuses a jar over `JAR_LIMIT`. The echo
  area is not told of a refused save; standard error is.
- **D23 (R34, rules unsure).** Document order uses the page's wall clock (`Date.now()` in
  the name, `core/src/web.rs:1631-1646`). If the clock goes back between two documents, the
  new document's snapshot is dropped as older and no resync is asked: the mirror stays on
  the old document until the next navigation. Whether to order by the view's commits
  instead is open.

Found by the second pass (2026-11-21):

- **D24 (R174).** Resolved (third round): every request that names a page id names its document too (`activate`, `focus`, `setValue`, `remove`, `markChosen`, `writeField`, a hint's), the script does nothing for another `DOC`, and the mirror is current only once a snapshot of a document other than the one left at the last `Committed` is applied (`WebPage::current`); until then `web-click`, `web-focus`, `web-set-value`, R44's requests and `web-edit-field-commit` fail with `The page has shown another document since`. As found: no call names its document. `web_click`, `web_focus_node`,
  `web_set_value` (`core/src/web.rs:1939-1963`), hints (`core/src/web.rs:2634-2637`) and
  the script's `activate`, `focus`, `setValue`, `remove`, `writeField`
  (`core/src/web/edom.js:1167-1259`) take a bare id, and `elementOf` looks it up in the
  current document's ids (`core/src/web/edom.js:90-94`), which restart at 1
  (`edom.js:79`). Nothing marks the mirror stale at `Committed` (`core/src/web.rs:1443-1456`
  keeps it). `web-edit-field-commit` compares the field's document with `page.doc`
  (`core/src/web/field_edit.rs:226-239`), the *mirror's* document, which lags the view: after
  a navigation commits and before the new snapshot is applied (or forever, if it is never
  applied, D31), the owner's text is written into whatever editable element has the same
  id in the new document, possibly of another site.
- **D25 (R175).** Resolved in the script (third round, 2026-11-22), unchecked by a test (it needs a window): `reportFocus` counts a focus as the user's only for the element the trusted click landed on (or one holding it, or its label's control) or the one the editor asked to focus, visible and at least 2 by 2 px (`userChose`), and `lastEditable` is the last such field. As found: `reportFocus` counts any focus within 1000 ms of a trusted gesture or an
  editor request as the user's (`core/src/web/edom.js:544`), whatever element took it and
  whether it is visible: a page that moves the focus to a hidden field just after a click
  is given the keyboard (R47) and receives keys the owner meant for edom. `lastEditable`
  takes any trusted `focusin` (`core/src/web/edom.js:169-171`), which a page's own
  `focus()` produces, so `p` pastes the kill ring's newest entry into a field the page chose.
- **D26 (R176).** Resolved (third round, 2026-11-22): `write_loop` writes 500 ms after the last change or 5 s after the first one not yet written, whichever is first. As found: The writer waits for 500 ms without a change (`recv_timeout` restarted by
  every `Save`, `core/src/history/mod.rs:104-128`): a page whose title or script-moved URL
  changes more often than that (`history_title`, `core/src/history/mod.rs:483-508`, at every
  flush and every 1000 ms) keeps the history from being written until it stops; a crash
  meanwhile loses every visit since.
- **D27 (R177).** Resolved (third round, 2026-11-22): `WebPage::script_moves` counts them per document, at most `SCRIPT_MOVE_VISITS` (20). As found: Script moves are recorded without bound (`core/src/web.rs:1657-1678`,
  `history_visit`): a page that calls `history.pushState` with a new path at each flush adds
  an entry a second or more, and R86's eviction then removes the owner's least wanted real
  entries; left open overnight it can replace most of the history.
- **D28 (R178).** Resolved in part (third round, 2026-11-22): an `always` grant answers only while a window shows the page. Left: grants are still keyed by (profile, origin, kind), so a frame's grant follows its origin into every page that embeds it (the file's format would change). As found: The `always` check runs before R108's (`core/src/web/ask.rs:308-323`
  before `:334`): a page with a camera grant that no window shows gets the camera without a
  prompt. Grants are keyed by (profile, origin, kind) only (`core/src/web/ask.rs:313`), so
  a frame's grant follows that origin into every page that embeds it.
- **D29 (R179).** Resolved in the core (third round, 2026-11-22): a `PopupWanted` more than 1 s after `web-extension-popup` is not shown and is said once in 10 s per extension; the host still does not give the completion handler an error (unchecked, windowed). As found: `presentPopupForAction` is passed on as `ExtensionPopupWanted`
  (`webview/src/mac.rs:5170-5182`) and shown whenever the main buffer is a page of that
  profile (`core/src/web/extensions.rs:651-656`), taking the keyboard: an extension can
  open its popup while the owner types into a page.
- **D30 (R180).** `certs_seen` is one map by host for every view and profile
  (`webview/src/mac.rs:180`, `:909-913`, `:967`): a certificate another view or port of the
  same host showed later is the one offered to pin.
- **D31 (R181, R182).** Resolved (third round, 2026-11-22), unchecked by a test (windowed): the script counts an upper bound of each item's UTF-8 (three bytes a unit, attributes and hrefs included) and stops below 8 MiB less 256 KiB (`MAX_SIZE`); the host reads the message's `length` and drops one over 8 Mi units uncopied, passing an empty message the core counts as dropped. As found: the script's bound counts items and text only
  (`core/src/web/edom.js:182-186`); attributes (11 of 512 UTF-16 units, an href of 2048,
  `edom.js:190-209`) are not counted, so a page of many elements with long attributes makes
  every snapshot larger than 8 MiB. The host copies the whole body on the main thread
  before any check (`webview/src/mac.rs:591`), and the core then drops it
  (`core/src/web.rs:1496-1499`); the mirror stays on the last document it had (D24), and
  R148 asks for a new snapshot every 2 s, each copied again.
- **D32 (R183, R184).** Mostly resolved (third round, 2026-11-22): `engine/src/html.rs`
  (`convert`) walks the parsed document with its own stack and nests at most 512 elements
  (`HTML_MAX_DEPTH`), so a file of 100,000 nested elements is shown, not an abort
  (html5ever does not bound nesting; its `RcDom` drops iteratively); `decode_items` refuses
  items nested more than `MIRROR_MAX_DEPTH`; the reader's walk is iterative; the script
  treats a kept element deeper than 512 as a wrapper. Left: the script's `walk` still
  recurses per level (JavaScriptCore throws `RangeError` on a page deep enough, the snapshot
  is then not sent; no crash of edom). The patch half is resolved (SEC-0178,
  `spec/web/browser-security` D86): a patch is counted from the mirror's top.
- **D33 (R185).** Resolved (third round): the reader writes `href` only for `http:` and
  `https:` (`core/src/web.rs`, `web_reader_write`).
- **D34 (R186).** Resolved (third round, 2026-11-22) for `web_question`, its media and upload answers, `web_popup` and `web_link_in_new_buffer`, which now run under `for_page`; the downloads' and PDF captures' messages are not checked. As found: `web_question` (`core/src/web/ask.rs:296`), `web_popup`
  (`core/src/web.rs:1261`) and `web_link_in_new_buffer` (`core/src/web.rs:1240`) do not run
  under `for_page`, nor do the prompts' answers (`core/src/web/ask.rs:505`, `:567`): a
  private page's origins and URLs go to `*Messages*`.
- **D35 (R187).** Resolved with `spec/web/browser-security#R29` (SEC-0146,
  `core/src/web/reading.rs`), tested by
  `core/tests/web_security.rs::a_guarded_package_reads_a_page_only_with_a_grant_for_its_site`;
  a private page's buffer name (its URL or title) is still in `buffers`. As found: only
  the minibuffer was ever concealed: a guarded package or remote control's `eval` read a
  private page's text, nodes, URL and field-edit buffers.
- **D36 (R188, rules unsure).** The gate is refreshed after the engine handles an event
  (`shell/src/web.rs` module comment, `KeyGate`); whether winit hands a key to the engine
  before AppKit dispatches the next one is not established, so a key typed right after `i`
  may still be routed by the old gate and run as a `web/normal` command (`h` is
  `browse-back`). Needs a windowed test with keys sent back to back.
- **D37 (R189).** A window's view gets a new content controller from `configure`
  (`webview/src/mac.rs:839`, `:1024-1053`) with no rule list in it; its lists are attached
  only when the host installs it (`install_popups`, `webview/src/mac.rs:1380-1393`, then
  `attach_rule_lists`, `:1376`), after WebKit has the view. What the opener writes into the
  window's `about:blank` document before then is not guarded: a public page can reach a
  local host through a window it opens on a click. Unverified in a window.
- **D38 (R190, R145).** Resolved (third round, 2026-11-22) for the hints' messages (`shown_name`, 200 characters) and the field buffer's name (the page's 40, the label's 60, cleaned). As found: The core takes a hint's text and a field's label as the script
  sent them: `Following <text>`, `In the field <text>`, `Pressed <text>`, `Opened in a new
  buffer: <text>` (`core/src/web.rs:2629`, `:2638-2642`) and the field buffer's name
  `*edit <page>: <label>*` (`core/src/web/field_edit.rs:170-171`) are neither cut nor
  cleaned of format characters (R145): a content process can send 8 MiB of text, and the
  script itself keeps bidirectional overrides in a field's label.

Found by the third hardening pass (2026-11-22):

- **D39 (R191).** Resolved (round 5, 2026-11-22): the copy is made under a fresh name beside the one taken and renamed onto it, so the name stays taken until the copy is in place; the test plays `EXDEV`. As found: Reopened in part (fourth pass, 2026-11-22): no test calls
  `FileAccess::copy_keeping_attributes` (`core/src/fs.rs:765-793`); the test the table
  cited checks a save. The copy releases R102's exclusive name before it copies:
  `web_keep_download_in` removes the file `create_new` made (`core/src/web/download.rs:383`)
  and `copy_file` then writes the name without `O_EXCL`, so a file made there in between
  is replaced. Resolved otherwise (fourth round): a rename that fails with `EXDEV` (`os error 18`) makes `web_keep_download` copy the file onto the name taken (`FileAccess::copy_keeping_attributes`: the flushed copy, then its extended attributes; a copy that cannot carry the quarantine is removed and the download said not kept), and the downloaded file is removed only after the copy is in place. As found: `web_keep_download` (`core/src/web/download.rs:233-243`) takes the name
  with `create_new` and moves the file with `FileAccess::rename` alone
  (`core/src/fs.rs:500-504`, `RealFs::rename` is `std::fs::rename`, `:1207-1209`); across
  volumes that fails with `EXDEV`, and the error path (`core/src/web/download.rs:257-261`)
  removes the downloaded file and says `NAME was downloaded but not kept: Cross-device
  link`. With the downloads directory on an external disk every download is lost. Found by
  reading.
- **D40 (R192).** Resolved (fourth round): a visit time later than a day past now is taken as now when the history is read and when a visit is recorded, and a first visit is never later than the last (`clamp_visit_times`). As found: `history_from_text` (`core/src/history/mod.rs:252-290`) takes any
  `last_visit` the file holds; recording a visit keeps the later of now and the stored time
  (`:554`), `frecency` saturates the age at 0 (`:82`), and `history_clear(Some(d))` keeps
  every entry with `last_visit >= cut` (`:644`). Found by reading.
- **D41 (R193).** Resolved (round 5, 2026-11-22): in part: the quit's question counts the downloads waiting for where to keep them. A download under way is not known to the core (no event says one started), and nothing empties `edom-downloads` at start. As found: The quit's question counts buffers only (`unsaved_work_buffers`,
  `core/src/session.rs:1718`): a quit with a download under way, or with downloads waiting
  for their question (`Downloads::unplaced`, `core/src/web/download.rs:89-95`), says
  nothing and loses them. Nothing removes `$TMPDIR/edom-downloads` at start
  (`webview/src/mac.rs:327-346` makes it; only `remove_temp_dir` empties one download's
  directory), so a crash's downloads stay until macOS cleans the directory.
- **D42 (R194).** Resolved (round 5, 2026-11-22): in part: a cookie jar of a newer version is `JarError::Newer`, not set aside, so the shell keeps it unread and saves none over it; an HTTPS hosts file of a newer version, or over 4 MiB, is left as it is and the hosts kept for the run, and the writer stops below 4 MiB. The permissions and extensions files are as found. As found: HTTPS hosts: `set_web_https_hosts_file` (`core/src/web/bar.rs:330-371`)
  reads any first line but `edom-https-hosts 2 SALT` and `edom-https-hosts 1` as no hosts
  and the next `https:` visit writes the file whole over it; so does a file over 4 MiB,
  which nothing keeps it under (a line is about 70 bytes: some 60 000 hosts). The build
  before 2026-11-22 reads version 2 as no hosts the same way and writes version 1 back
  with the names in the clear: going back one build and forward again forgets every host,
  and HTTPS first's never-fall-back (R13) with them. Cookie jars: a jar of a newer version
  is `JarError::Format` (`webview/src/jar.rs:703-716`) and is set aside as
  `cookies.jar.bad` with the profile started empty (`:1018-1028`); the next save writes
  an empty jar, so going back a build signs the owner out of every site and coming
  forward again does not read the set-aside jar. Permissions and extensions: a first line
  that is not this build's is no grants (`core/src/web/ask.rs:204-208`,
  `core/src/web/extensions.rs:341-345`) and the next grant writes the file over. Found by
  reading.
- **D43 (R195; D39 rechecked).** Resolved (remote fixes, 2026-11-22): the name is taken at once and the copy and its rename are made on a thread of their own, which says `Downloaded PATH` or why not (`web_keep_download_in`). A `.part` file left by a crash is still removed by nothing. As found: D39's fix is there: the copy is made under
  `.NAME.edom-PID.part` and renamed onto the name taken (`core/src/web/download.rs:421-446`);
  `copy_keeping_attributes` refuses a copy that lost the quarantine
  (`core/src/fs.rs:786-814`). But the copy is made by `web_keep_download_in`, an `Editor`
  method on the editor's thread (`download.rs:404-473`): a download of some gigabytes
  kept on an external disk holds typing for as long as the copy takes, and on a network
  volume that stopped answering, indefinitely. A `.part` file left by a crash in the copy
  is removed by nothing (the start's sweep is of `edom-downloads` only). Found by reading.
- **D44 (R191, R196; sixth pass; medium, a download lost). A failed copy to another volume
  deletes the download.** Resolved (round 6, 2026-11-23): a copy that fails removes its partial copy and the name it took and keeps the download in `edom-downloads`, the message saying where (`... was downloaded but not kept: REASON; it is in PATH`); the download is removed only after a copy that succeeded. Test: `core/tests/web_security.rs::a_copy_that_fails_keeps_the_download`. As found: The copy thread of `web_keep_download_in`
  (`core/src/web/download.rs:460-486`) removes the downloaded file
  (`let _ = files.remove_file(&path)`) whatever the copy's result; when the copy or its
  rename fails it removes the target and the `.part` too, so nothing of the download is
  left. R191's "MUST NOT be removed for EXDEV alone" is kept only for a copy that succeeds.
  Found by reading.
- **D45 (R195, R197; sixth pass; low). A quit does not wait for a copy.** Resolved (round 6, 2026-11-23): the copies under way are kept (`Downloads::copying`); the quit's question counts them (`1 download is being copied`), and a quit that goes on removes each one's partial copy and its name when that is still empty (`web_downloads_abandon_copies`), the download staying in `edom-downloads`. Not yet: the next start's removal of an empty name whose `.part` remains (after a crash), as R197's last sentence says. Test: `core/tests/web_security.rs::a_quit_counts_copies_under_way`. As found: The copy runs on
  an unjoined thread (`edom-download-copy`, `download.rs`, after `:438`) that no quit waits
  for or counts (`confirm_quit`, `core/src/files.rs:1839`, knows only downloads waiting for
  a directory). A quit or crash mid-copy leaves a 0-byte file under the download's own name
  (made by `create_new`, `download.rs:419`), the hidden `.part` (D43), and the download only
  in `edom-downloads`. A failure to start the thread says so but leaves the empty name
  taken. Found by reading.

### Seventh pass (2026-11-24)

D44 and D45 hold: a failed copy removes only its partial copy and the name it took and
says where the download is (`core/src/web/download.rs:507-512`, `:520-526`); a quit counts
the copies under way (`web_downloads_copying`, `:292`) and removes each one's partial copy
and its still-empty name (`web_downloads_abandon_copies`, `:299-307`). A copy that ends
while the quit removes its partial copy fails its rename and goes the failed copy's way,
the download kept. The download R196 keeps is in the system's temporary directory
(`edom-downloads`), which macOS empties on its own schedule; the message says where it
is, and R196 asks no more.

### Eighth pass (2026-11-24)

Checked against the code: R198's order holds at a quit (`Cookies::site_data_sealed`,
`shell/src/cookies.rs:531-646`: the cookies fetched, the writer joined, every view of the
profile ended, its extensions unloaded, then the seal on a thread of its own); a copy whose
listing changed is refused at a quit and kept for the next start
(`webview/src/sitedata.rs:621-690`, `SiteDataError::Unsteady`); the note is removed before
the live directory (`retire_live`, `:727-734`); a backup is a hard link made before the
rename, so a quit cut short leaves an archive (`keep_backup`, `:588-614`); a restore reads
the backup into the staging directory before the rotation can remove it, and a backup
that does not open leaves the live directory and its note for the next start's re-seal
(`restore_backup`, `:696-721`). A seal thread still running when the 20 s wait ends is cut
off by the process's end; every point it can be cut at leaves an archive and, unless the
note was already removed, the live directory to re-seal. The tests cited for R198 and
R199 exercise the failure paths (a directory that never holds still; a backup that is not
there).

- **D46 (R201; eighth pass; low, a seal made unsteady or a late write lost). A closed
  profile's store is made again.** `WebViews::profile` (`webview/src/mac.rs:5302-5320`)
  makes a store for any profile not in `profiles.stores`, and `close_profile`
  (`:5658-5682`) removes the profile from that map; only view and extension-page creation
  check `profile_closed` (`:1491`, `:6672`). `fetch_cookies` (`:5430`), `fetch_site_data`
  (`:5456`) and `clear_site_data` (`:5492`) go through `profile()`. A cookie change the
  observer reports while the quit waits for the cookies (`Cookies::changed`,
  `shell/src/cookies.rs:677-686`, still `saves` after `ready_to_quit` began) sets
  `next_save`; `App::tick` runs during the quit (`shell/src/app.rs:1579-1608`) and
  `Cookies::tick` (`shell/src/cookies.rs:713-730`) then calls `fetch_cookies`, which opens
  WebKit's persistent store of the closed profile again over the live directory the seal
  thread is listing, reading or removing. `WebCommand::FetchSiteData` and `ClearSiteData`
  from a Lisp timer or remote control during the quit do the same
  (`shell/src/web.rs:552-555`). At best the seal finds the directory unsteady and leaves it
  for the next start; at worst what the new store writes after the seal's second listing
  is removed with the live directory. Found by reading.
- **D47 (R202; eighth pass; medium, privacy). Clearing site data leaves it in the
  backups.** Resolved (round 8, 2026-11-24, WV-0074): `SiteData::discard` and
  `web-clear-profile` (through `Cookies::forget_backups` when the host clears a profile
  whole) remove `.bak.1` to `.bak.3`, and the editor forgets the copies and any restore
  asked for; clearing one site says that the earlier copies keep it, and
  `web-restore-site-data`'s question says a site's data cleared since comes back. As
  found: `SiteData::discard` (`webview/src/sitedata.rs:508-521`) removes the live
  directory, the staging directory, the archive, the note and the last seal's record, but
  not `site-data.sealed.bak.1` to `.bak.3`; `web-clear-profile` and `web-clear-site-data`
  (`core/src/web_profile.rs:618-660`, `:467`) clear WebKit's store only. A site the owner
  cleared to sign out of, or a profile set not to be saved, stays readable with the key in
  up to three backups (for an unsaved profile, until it is saved again and three quits
  pass), and `web-restore-site-data` puts it back without saying so. Found by reading.
- **D48 (R203; eighth pass; medium, the copy that would undo a loss is lost). Three
  restarts use up the backups.** Resolved (round 8, 2026-11-24, WV-0074): `keep_backup`
  rotates `.bak.1` into `.bak.2` and moves the old `.bak.2` to `.bak.3` only when `.bak.3`
  is missing or the old `.bak.2` was sealed a day or more before the new `.bak.2` (else
  the old `.bak.2` goes and `.bak.3` stays); a `.bak.1` that is the archive itself (a
  quit cut short after the link) is kept as it is, not rotated. The total stays three
  archives. As found: Every seal rotates the backups (`keep_backup`,
  `webview/src/sitedata.rs:588-614`): each quit, each start that re-seals a live directory
  (`open`, `:373-405`) and each restore. R200's case (a quit that loses a login) is noticed
  in the next run; that run's quit, and two more, push the last good copy out of `.bak.3`.
  A crash at each start (the live directory re-sealed, R173) does the same in three
  starts, and a quit cut short between `keep_backup` and the rename leaves `.bak.1` equal
  to the archive, so the next seal keeps two copies of one archive. Found by reading.
- **D49 (R200; eighth pass; unverified). What a page writes as it is closed.** R198 ends
  a profile's views by releasing them (`WebViews::destroy`, `webview/src/mac.rs:1677`);
  whether WebKit runs a page's `pagehide` and `visibilitychange` handlers then, and whether
  what they write to local storage or IndexedDB reaches the store before the 600 ms quiet
  ends, is not established. Many sites save their settings there; R200's tests write from
  timers and on demand, not from those handlers.
- **D50 (R98, R198; eighth pass; low). A run whose cookie writer did not start seals no
  site data at a quit.** `Cookies::ready_to_quit` (`shell/src/cookies.rs:732-735`)
  returns at once when the cookies are not being saved (`KeyState::Off`: the writer thread
  could not be started, `:426-433`), before `site_data_sealed`, though `place_sites` had
  already kept the profile's site data (`:443-488`). No view is ended and nothing sealed;
  the next start re-seals the live directory, waiting at most 6 s, and keeps a copy it
  marks unsteady if a WebKit process of this run still writes. Found by reading.

### Ninth pass (2026-11-24)

D47 and D48 were checked against the code and stay resolved: `SiteData::discard` ends with
`forget_backups` (`webview/src/sitedata.rs:519-546`); a profile cleared whole has its
backups removed by the host (`shell/src/web.rs:553-565`, `Cookies::forget_backups`,
`shell/src/cookies.rs:494-502`) and its restore forgotten by the editor
(`core/src/web_profile.rs:467-472`); `keep_backup` rotates by age and keeps a `.bak.1`
that is the archive itself (`webview/src/sitedata.rs:618-660`). The tests cited for R202
check the two halves apart (`SiteData` in `sitedata.rs`, the editor's message in
`core/tests/web_profile.rs`); none sends `ClearSiteData` through `WebHost` to see the
backups go, which is where D51 lies. D46 (R201) is open: nothing of round 8 touched it.

- **D51 (R204, R202; ninth pass; medium, privacy). Clearing a profile whose site data is
  not in place this run is undone at the next start.** `place_sites`
  (`shell/src/cookies.rs:443-488`) leaves a profile's site data sealed and its store in
  memory when it cannot put it in place (`persist_profile` refused, the start thread's
  error), saying only `The default profile's site data is not kept in this run (it stays
  sealed)`. `web-clear-profile` and `web-clear-site-data` then clear the store in memory
  (`WebViews::clear_site_data`, `webview/src/mac.rs:5492`); `Cookies::forget_backups`
  removes backups only of the profiles in `self.sites`, those put in place
  (`shell/src/cookies.rs:496-502`), and with no cookie writer at all (`cookies` is
  `None`) nothing is removed (`shell/src/web.rs:558`). The archive and its backups keep
  every site's local storage and IndexedDB, and the next start puts them back; the echo
  area said `Cleared the data of ...`. A site the owner cleared to sign out of is signed in
  again at the next start. Found by reading.
- **D52 (R152, R187, R134; ninth pass; low). Tests of what only the owner may do do not
  cross the boundary.** R152's test types into the question with `apply_batch(...,
  TxnSource::Lisp, ...)` and runs `exit-minibuffer` with `Editor::run_command`
  (`core/tests/web_ask.rs::only_the_owners_typed_keys_answer_a_permission_or_upload_question`),
  not through the Lisp host's `ops` and `run-command` or remote control's keys and
  `answer`; R187's makes the principal acting inside the core (`with_principal`), and its
  real boundary, the host's `query`, lets remote control's `eval` read private pages
  ([browser-security D42](browser-security.md#D42)). R134's tests enable as the owner only:
  no test runs `web-extension-enable` for another principal, through the core or the host. Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D51** Resolved: the site data of a profile that could not be put in place is kept as
  `unplaced`; clearing the profile whole removes its sealed archive, earlier copies and note
  (`Cookies::forget_unplaced`), and clearing one site says the sealed copy keeps it until the
  profile is cleared whole. With no cookie writer at all nothing is sealed either.
- **D52** Still open, except R187's query through the host (browser-security R52's tests).

### Tenth pass (2026-11-24)

D51's resolution was checked against the code: a profile whose site data could not be put
in place is kept as `unplaced` (`shell/src/cookies.rs:478-491`), a whole clear removes its
sealed archive and copies after clearing the views (`shell/src/web.rs:553-569`,
`Cookies::forget_unplaced`), and a one-site clear says the sealed copy keeps it. It holds.
The R99 change to the history (`browsing.unrecorded`, `core/src/browse.rs:624-628`,
`core/src/web_profile.rs:335-338`, `core/src/history/mod.rs:1053-1055`) skips the next
visit of the buffer only; a load that fails before any visit leaves the mark on the buffer,
so the next page the owner opens there is not recorded (privacy-safe, low).

- **D53 (R205; low, data loss in a recovery copy; performance).** `history_set_aside_retain`
  (`core/src/history/mod.rs:1232-1274`) reads, decrypts and rewrites every set-aside history
  that opens, on the editor thread, at every `history_delete` (:1287) and every
  `clear-history` of older pages (:1324); and when the rewrite fails
  (`write_private_here` returns an error) it removes the file (`if !written { remove_file }`,
  :1266-1268), every other page in it lost, as `history_backup_retain` does with the plain
  copy (:1216-1223). The `history.forgotten` mark (:1270-1273) is
  removed only by a whole clear (:1311-1315), so after a restore every later restore says
  pages "may have come back". Found by reading.
- **D54 (R206; medium, the owner's logins and history lost with their copies).**
  `web-clear-profile` (`core/src/web_profile.rs:634-680`) is `external` and, given the profile
  and `"yes"` as arguments, clears with no question (:646-648); since round 8 and 9 a whole
  clear also removes the earlier copies (`site_data_backups`, `web_profile.rs:473-476`) and
  the sealed archive of a profile not in place (`Cookies::forget_unplaced`). None of
  `web-clear-profile`, `web-clear-site-data` or `clear-history` is among
  `owner_only_command`'s names (`core/src/principal.rs:249-279`), so a guarded package
  holding `external`, or remote control with the `external` capability or a command grant,
  removes every login of the default profile and every copy that would bring them back.
  `clear-history`'s confirmation (`confirm_clear`, `core/src/history/mod.rs:1370-1383`) is an
  ordinary prompt its opener answers. Found by reading.

### Round 10 (2026-11-25)

- **D53** Resolved in part: a set-aside history whose rewrite fails is kept whole and
  counted for the `history.forgotten` mark; one with no page left is removed. Still open:
  every set-aside file is rewritten on the editor thread at each deletion (R205's bound),
  and a restore that took every set-aside file back leaves the mark. Tested by R205's test.
- **D54** Resolved: `web-clear-profile` and `clear-history` are owner-only commands, and
  `web-clear-site-data` naming no site is refused to every other principal. Tested by
  R206's test.
