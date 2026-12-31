# The browser's security

Written from the code as of 2026-11-22 (`webview/src/mac.rs`, `core/src/web.rs`,
`core/src/web/`, `core/src/web/edom.js`, `engine/src/bar.rs`, `engine/src/view/fit.rs`,
`webview/src/jar.rs`, `webview/src/guard.rs`) and a review of the protections Safari,
Firefox and Chrome give, one by one: what edom does, what WebKit's `WKWebView` gives an
embedding application for free, what it leaves to the application, and where edom's own
additions (the mirror, the page script, page keys, hints, field editing, the reader,
extensions, downloads, names and prompts built from page content) open a way a plain
browser does not have. Decisions: WV-0028, WV-0030 to WV-0039, WV-0054, SEC-0050 to
SEC-0054, SEC-0061, SEC-0070, SEC-0076, SEC-0079, SEC-0087, SEC-0096, SEC-0099 to SEC-0101,
SEC-0120, SEC-0175 (`docs/design/decisions/`).

## 1. Scope

This part covers what protects the owner from a web page, a network attacker and a web
extension, across every part of the browser: the settings each view is made with, the
channel between the page script and the core, what the owner is shown about a page (the
bar, buffer names, prompts), transport security, phishing and downloads, privacy,
local access, permissions, extensions and the engine itself.

It restates no rule of `spec/web/browser.md` or `spec/web/pdf.md`; it cites them
(`spec/web/browser#R11`) and adds the rules they lack. It does not cover the Lisp guard,
grants and trust (`spec/security/`), or the threat model as a whole
(`docs/threat-model.md`).

## 2. Terms

- **WebKit's part**: what `WKWebView` and WebKit's processes do whatever the embedding
  application does: the WebContent, Networking and GPU processes and their sandboxes, the
  same-origin policy, certificate checks, storage partitioning and the rest of §7's list.
- **Embedder's part**: what WebKit leaves to the application: every delegate (navigation,
  UI, download, script messages, authentication), the configuration and preferences, the
  chrome (address, indicator, dialogs) and everything edom builds on the page.
- **Page-started navigation**: a navigation a document of the page starts (a link, a form,
  `location`, `window.open`, a redirect, `meta refresh`), as opposed to an **owner-started
  load**: typed at a URL prompt, a bookmark, the history, the session, `system-open`
  (SEC-0079), `browse-reload`, back and forward.
- **Line of death**: the edge below which a page cannot draw: a window's mode line, and
  below it the echo area and minibuffer.
- **Activation**: WebKit's transient user activation of a document, which lets it open a
  window, write the pasteboard and do the other things a browser allows only just after a
  click or a key.
- **Local host**: as in `spec/web/browser.md` §2 (`crate::net::is_local_host`).

## 3. Interface

The rules below also name the ones they change (`web-page-info`, the bar,
`clear-history`, `web-clear-profile`) and the host's `WebViews::settings`.

| Item | Kind | Contract |
|---|---|---|
| `web-pdf-open` | command, external; `g P` (`web/normal`), `C-c C-d` (`web/emacs`) | R22 |
| `web-browse-with-external-browser` | command, external, the owner's; `&` (`web/normal`), `C-c &` (`web/emacs`) | R103 |
| `web-external-browser` | setting, string, `com.apple.Safari`, anyone | R103 |
| `web-fullscreen` | setting, bool, `t`, anyone | R102 |
| `WebCommand::OpenExternally { url, application }` | core to host | R103 |
| `web-private-lockdown` | setting, bool, `t`, anyone | R39 | `core/tests/web_security.rs::page_info_says_the_webkit_version` |
| R40 |
| `WebCommand::OpenPdf { buffer, url }` | core to host | R22 |
| `WebCommand::Tell { buffer, message }` | core to host | R7 |
| `__edom.openLink(doc, url)` | page script, run by `WebCommand::Eval` for the owner's act | R100 |
| `TabAction::Load { id, url }`, `WebExtensionTabAction::Load { id, url }` | host to core | R86 |
| `Editor::web_navigation_method(buffer, url, main_frame, new_window, method)` | Rust | R19, R21 |
| `Editor::web_ask_waiting()` | Rust | R17 |
| `Editor::page_shown_url(buffer)` | Rust | R13 |
| `edom_core::shown_url(url)` | Rust | R10, R12 |
| `GrantKind::Page` (`page`, `#:grants (pages)`) | grant | R29 |
| `query`'s `invoke` | protocol, version 20 | R29 |

## 4. Behaviour

### The views' settings

- **R1.** Every view edom makes (a page, a window a page opens, an extension's own page)
  MUST have, and `WebViews::settings` MUST report: fraudulent website warnings on,
  `javaScriptCanOpenWindowsAutomatically` off, `isInspectable` off unless
  `--web-inspectable` (WV-0031); `upgradeKnownHostsToHTTPS` on (WebKit's default);
  element fullscreen (`isElementFullscreenEnabled`) as `web-fullscreen` says (R102); and
  Lockdown Mode as the
  system has it (`WKWebpagePreferences.isLockdownModeEnabled` never set by edom).
- **R2.** edom MUST NOT weaken WebKit's part: no `allowFileAccessFromFileURLs` or
  `allowUniversalAccessFromFileURLs`, no URL scheme handler (`setURLSchemeHandler`), no
  `loadFileURL` of a page, no `_`-prefixed private interface that changes security
  (gesture forcing aside, R7), no answer to a server-trust challenge of a public host
  (SEC-0076), no `NSAppTransportSecurity` exception.
- **R3.** Safe Browsing. Whether a view of edom shows WebKit's warning for a page on
  Safe Browsing's lists MUST be established by a windowed test against a known test page
  before the threat model claims it. (The preference itself is R1's, read back by
  `print protections`; a known test page is on the network, which no test of edom
  reaches, D2.) While WebKit shows its warning, no key of edom's
  (hints, `web-click`, `RET` through `web-pass-key`) may act on it: only the owner's
  pointer on WebKit's own buttons goes past it.

### The page script and the core

- **R4.** The host MUST pass on a script message only when its `frameInfo` is the main
  frame of the view and its `world` is edom's script world; any other message is dropped
  and counted as `spec/web/browser#R30` counts one too long. (The script is injected into
  main frames only and the handler exists only in its world, so no other frame should
  post; this holds the line if WebKit or an extension's world ever does.)
- **R5.** Everything a message says is the page's choice (a compromised content process
  can send any text within `spec/web/browser#R30`). A message MUST only change that page's
  own mirror, focus state, hint list, selection reply and field-edit reply; no message
  may name a command to run, a key, a file, a profile, or a URL edom loads without an
  owner key (`F` and Command-click have the page open a URL the owner chose to follow,
  R100).
- **R6.** A field whose computed `-webkit-text-security` is not `none` is secret for
  `spec/web/browser#R23` (its value is not mirrored, `spec/web/browser#R112` does not
  edit it), as one that was ever `type=password` is: pages that draw their own masked
  password fields use it.
- **R7.** Activation. WebKit runs `evaluateJavaScript` as a user gesture (WV-0032). The
  core MUST NOT send a page a `WebCommand::Eval` that is not the direct effect of an owner
  key, click or command on that page (a `resync()` a dropped patch asks for, a hint
  cleared because another buffer was chosen); what the core must tell the script
  otherwise goes through a channel that gives no activation (the reply to a message the
  script posts, `addScriptMessageHandlerWithReply`). A page MUST NOT gain activation, and
  so a window (`spec/web/browser#R17`, switched to), a pasteboard write or a download
  by gesture, from anything but the owner acting on it.
  - The channel: the script posts a wait to the handler `edomWait` (with a reply, in
    its world); the host answers it with the messages the core sent as
    `WebCommand::Tell { buffer, message }` (each a JSON array: a name and its
    arguments), keeping at most 64 for a script that is not waiting, the oldest going
    first. The script understands only `resync`, `clearHints`, `hints` and `replace`
    (R19) and waits again. A wait the host does not answer otherwise is answered with
    `[]` when the next wait comes and when the view goes (WV-0068).
  - Sent as `Tell`: the snapshot a dropped patch or a full queue asks for, hints
    cleared (whoever ended them), labels drawn again after R8, and R19's navigations.
    Every other `Eval` is a command's.
- **R8.** Hints cannot be moved under the owner. Hint labels MUST be drawn where the
  page's styles and scripts cannot change or cover them (edom's own layer over the view,
  or a closed shadow root whose styles the page's `!important` rules do not reach), and a
  chosen label MUST activate its element only if, at that moment, the element's box is
  within 2 CSS px of where it was labelled and `elementFromPoint` at its centre (in the
  script's world) is the element or inside it. Otherwise nothing is activated, the labels
  are drawn again, and the echo area says `The page moved what that hint was on`.
  - The script's `activateHint(doc, id)` does the check and posts `(moved DOC)` when it
    fails; the labels are a `div` host with every inline declaration important (above
    every rule of the page's, important ones included), in the top layer (`popover`,
    `showPopover`) where WebKit has it, holding a closed shadow root with the labels; a
    `MutationObserver` of the script's puts the host's `style` back and the host back in
    the document if the page changes them (WV-0069).
- **R9.** What tells a page that edom is there SHOULD be kept to what a feature needs:
  the hint and caret overlays (while shown), `tabindex=-1` given to an element `web-focus`
  focuses (`spec/web/browser#R43`), untrusted `mousedown`/`mouseup` around a hint's click,
  the page-world `Notification` override (WV-0030), and the user agent (R34). None of
  them is a secret; together they let a page serve edom something it serves no browser.

### What the owner is shown

- **R10.** Hosts are shown in ASCII (IDNA, `xn--`), never decoded to Unicode, in the bar,
  buffer names, the echo area, dialogs and `web-page-info`, until an IDN display policy
  (one script per label, no confusables, as Safari and Chrome do) is adopted (§10, Q2).
- **R11.** The bar never hides a host's registrable domain. When the window has no room
  for the whole host, the subdomain is cut from its left with `…` (`…login.example.com`),
  never the registrable domain and never at the right; the port follows the host whole.
  A host of more than 64 characters is cut so even in a wide window.
- **R12.** Userinfo is never shown as part of a page's address. A buffer named after a URL
  (`spec/web/browser#R5`), `Loaded <url>`, `Opened in a new buffer: <url>`,
  `A window of <host>: <url>`, `Following <url>` and the URL prompt's candidates show the
  URL without `user:password@`; `web-page-info` shows the full URL and then
  `(the address carries a user name)`.
- **R13.** A document with no host of its own shows the origin it belongs to: `blob:`
  shows the host of its inner origin (`blob:https://bank.example/…` shows `bank.example`)
  and an indicator from that origin (`not secure` for an `http:` one; for an `https:`
  one the view's report as for any `https:` page, `spec/web/browser#R15`); `about:blank` and `about:srcdoc` in
  a window a page opened show the opener's host and `about:blank`. The bar is never empty
  where a page's host would be.
- **R14.** A page whose certificate is trusted by the owner's pin (SEC-0076,
  `spec/web/browser#R139`) MUST NOT show the padlock that a certificate WebKit trusts
  shows: its indicator is `pinned`, and `web-page-info` says `secure: certificate pinned
  by you for <host>`.
- **R15.** A page's title is drawn as the page's: in the bar after the host and path, in
  the title's own face, and it gives way before the host does (`spec/web/browser#R145`
  bounds it). A page's buffer MUST NOT take the name of another buffer: a title or URL
  equal to an existing buffer's name gets ` <host>` appended (and then `<2>`, `<3>` as
  needed), so that a page titled `*Messages*` or `init.rkt` is not found by that name.
- **R16.** The line of death. No surface a page, a window it opens, a PDF it serves or an
  extension's popup draws may cover any window's mode line, the echo area or the
  minibuffer. Every question edom asks (permissions, uploads, certificates, extensions,
  grants, secrets) is asked only there. A page can draw a fake prompt above the mode line;
  it cannot draw one below it. The one exception is a page that fills the screen, which
  edom says over it (R102).
- **R17.** A page's question (`alert`, `confirm`, `prompt`, permissions, uploads) is
  asked only while its page is the buffer of the selected window. Asked from a page that
  is shown but not in the selected window, it waits (bounded by
  `spec/web/browser#R108`) and the echo area says, once, `<origin> has a question: select
  its window to answer`; selecting the window asks it. Keys typed into another buffer
  never answer a page's question.
  - The core asks the first queued question whose page is the selected window's buffer
    after every command and when a front end selects a window outside one
    (`Editor::web_ask_waiting`, after a click on a page); a queued question whose page
    no window shows any more is refused with `<origin> asked from a page no window
    shows: refused` (SEC-0145).
- **R18.** An origin without a host (a sandboxed frame, a `data:` frame, an opaque
  origin) is named in a question as `a frame with no origin in <page host>`, never as an
  empty host or `://`.

### Transport

- **R19.** HTTPS first keeps a page's navigation as the page made it. When a page-started
  `GET` navigation is upgraded (`spec/web/browser#R12`), the `https:` load MUST be made as
  a navigation of the same document (for instance `location.replace(<https url>)` run in
  the script's world, or WebKit's own upgrade where it has one), so that WebKit sends it
  with the page as its initiator: the same `SameSite` cookies, `Sec-Fetch-Site` and
  `Referer` as the `http:` navigation would have had. A page-started navigation that is
  not a `GET` (a form `POST`) to `http:` on an upgradable host is refused with
  `<origin> sent a form to <url> over http: refused` and is not replayed as a `GET`.
  Owner-started loads are upgraded with `WebCommand::Open` as now.
  - The core tells the script `["replace", <doc>, <https url>]` (R7's channel), and the
    script runs `location.replace` only while its document is `<doc>` and the URL is
    `http:` or `https:`. A page with no current mirror (its script cannot be told: a
    PDF in WebKit's viewer) is upgraded with `WebCommand::Open`. The `http:` fallback
    after a failure to connect is made the same way as the upgrade was. The host reports
    each navigation's method (`Event::Policy { method }`,
    `Editor::web_navigation_method`) (SEC-0144).
- **R20.** Certificates: a public host's certificate WebKit does not trust fails the
  load, with no way past it (SEC-0076); there is no certificate exception but a pin of a
  local host, given only by the owner's typed key (`spec/web/browser#R139`), kept for the
  run in `private`.
- **R21.** A page-started main-frame navigation from a page whose host is not local, to a
  local host (`http`, `https`, `ws`, `wss`; a redirect included), MUST be refused unless
  the owner allows it: an owner-only question `<origin> wants to open <url> on your
  network: y / n` (`y` lets this one through and, for the run, later ones from that origin
  to that host in that profile). Owner-started loads of local hosts are not asked about.
  A window a public page opens on a local host is a page-started navigation. (WebKit has
  no Private Network Access; the guard, SEC-0070, blocks subresources and frames only, so
  without this a public page reaches the home network and edom's own servers with
  top-level `GET`s and form `POST`s.)
  - Who started it is the core's to know, since the host does not say: the first
    main-frame navigation of a view after the core sent it `WebCommand::Open` of a URL of
    the same origin, `Go`, `Reload` or `ReloadFromOrigin` is owner-started; every other
    is page-started (SEC-0143).
  - The page it comes from is the URL its main frame was last let go to until a
    document commits (so a redirect comes from the URL redirected), else the document
    it shows, else, for a window with neither, its opener's.
  - `y` loads the URL as the owner's (`WebCommand::Open`, so a form's body is not sent
    again) or, for a window, in a new page buffer; `n` says `Refused <origin>'s
    navigation to <url> on your network`.

### Phishing, malware and downloads

- **R22.** A PDF that a page's main frame navigates to MUST NOT be parsed in edom's own
  process unless the owner asked for it (a key on the page, or `web-save-next-pdf`) while
  PDF parsing runs in edom's process (SEC-0099). Such a PDF is shown by WebKit's own
  viewer in the view (in WebKit's sandboxed processes), whoever started the navigation,
  and `web-pdf-open` (`g P` in `web/normal`, `C-c C-d` in `web/emacs`; external) fetches
  the page's URL again with the view's data store for edom's PDF view
  (`spec/web/pdf#R68`), saying `Opening <url> in edom's PDF view`. A response to it that
  is not a PDF is not written. A PDF file on disk opens in edom's view as before.
  (Owner's decision 2026-11-22, §10 Q3; WV-0067.)
- **R23.** A download's quarantine attribute MUST name edom (`edom` and a UUID per
  download, so that Gatekeeper and the quarantine database can tell it), and the file
  MUST carry `com.apple.metadata:kMDItemWhereFroms` with the download's URL and the
  page's URL, except for a `private` page, whose downloads carry the attribute without
  where-froms. The attribute is `0081;<seconds, hex>;edom;<UUID>`; the where-froms are a
  binary property list of the two URLs, the page's taken from the view when the download
  starts. A PDF fetched for edom's view (R22) is quarantined but has no where-froms.
- **R24.** Every download asks where to save it (the owner's decision of 2026-11-22, §10
  Q4, over the per-site question this rule first recommended). When the host reports a
  finished download that nothing waits for (a PDF captured for `web-save-next-pdf` or
  helia is handed on as before), the core asks, owner-only, `From <host>, save <name> to: ` (R65)
  with file-name completion, the input starting at the downloads directory and the
  cleaned name. The file waits in the host's temporary directory, quarantined, until the
  answer: a directory answered gets the name in it; a name that is taken gets ` (2)` and
  so on, never replacing a file; an empty answer or leaving the prompt keeps nothing
  (`<name> was not kept`) and removes the file. Downloads wait one at a time behind other
  prompts, at most 32; a later one is not kept (`<name> was not kept: too many downloads
  wait for an answer`). The bytes of a download the owner did not ask for are still
  written to the temporary directory before the question (SEC-0147). With no downloads
  directory set (tests, scripts) nothing is kept and nothing asked, as before.

### Privacy

- **R25.** What WebKit does for third-party cookies and storage in edom's stores (one per
  profile, persistent or not) MUST be established by a windowed test (a frame of another
  site sets and reads a cookie, `localStorage` and IndexedDB; `document.hasStorageAccess()`)
  and written in §7; edom MUST NOT claim Intelligent Tracking Prevention until it is.
  Every store's cookie policy (`WKHTTPCookieStore` `getCookiePolicy:`, all or nothing) and
  persistence MUST be read back from WebKit and reported (`WebViews::settings`:
  `cookies_allowed`, `persistent_store`). WebKit has no public setting for third-party
  cookies, partitioning or Intelligent Tracking Prevention (macOS 27 SDK:
  `WKWebsiteDataStore`, `WKHTTPCookieStore`, `WKPreferences`, `WKWebpagePreferences`,
  `WKWebViewConfiguration`); their `_`-prefixed settings are private and edom MUST NOT use
  them (R2), so they are what WebKit does by default and only the test establishes them.
- **R26.** The cookie jar keeps a cookie's partition. A cookie WebKit reports as held for
  a top-level site (partitioned) MUST come back from the jar in that partition, or not be
  written to it; no cookie becomes readable across sites by a save and a restore. As built:
  a cookie whose properties name a partition (a key with `partition` in it, any case, with
  a value; `NSHTTPCookie` has no public partition property) is not written to the jar
  (`edom_webview::jar::names_a_partition`).
- **R27.** `clear-history` of all entries, and `web-clear-profile`, MUST also forget the
  HTTPS hosts (`spec/web/browser` §5) of the profiles they clear: the file is a list of
  every site visited over `https:`. Forgetting them leaves HTTPS first's rule that a TLS
  failure never falls back (`spec/web/browser#R13`).
  - `clear-history` of everything forgets `default`'s; `web-clear-profile` forgets that
    profile's, and with a site only that host's.
  - The file keeps salted SHA-256 digests of the hosts, not their names, so that it is
    no list of the sites visited to whoever reads it; `web_https_seen` compares digests.
- **R28.** A `private` page leaves on disk only what the owner keeps on purpose (a
  download kept in the downloads directory, a PDF copy saved): no history, session entry,
  HTTPS host, pin, grant, extension storage, field-edit buffer, PDF text, `*Messages*`
  entry (`spec/web/browser#R186`), or prompt history entry of its URL prompt and find.
  Pages of `private` share one store for the run (cookies included), and the owner is told
  so where `private` is described: `browse-url-in-profile`'s docstring, and
  `web-page-info` of a private page says `private: its cookies and site data are shared
  with this run's other private pages, and forgotten when edom quits` (before the WebKit
  version, R39).
- **R29.** A page's mirror is the owner's reading. The text, nodes, attributes, URL and
  title of a page of any profile, and its field-edit buffers, are refused to guarded
  principals and to remote control's `eval` (`effect-denied`) as a concealed buffer's are
  (`spec/security/principals#R28`), unless the owner granted that principal reading of
  that site (owner's decision, §10 Q5; `spec/web/browser#R187` already holds this for
  `private`).
  - The owner's own code (the init files and the owner's packages, SEC-0071) always reads
    pages. Another principal is refused (`effect-denied`, `<principal> may not read the
    web pages of <host> unless you allow it`) unless it holds a `page` grant for the
    page's host (`GrantKind::Page`, `#:grants (pages)` or `(page "<host>")` in a
    `use-package` declaration); the refusal asks the owner as any grant is asked
    (`Let PACKAGE read the web pages of <host>?`, `no` / `once` / `always`). A `private`
    page is refused to every principal but the owner, grant or not (`<principal> may not
    read a private page`).
  - Which queries read a page: every query in the page's buffer or a field-edit buffer of
    it but `point`, `point-max`, `rev`, `position`, `region`, `focus`, `buffers`,
    `packages`, `setting`, `setting-type` and `major-mode`; `text`, `node`,
    `element-by-id` and `elements` of a node in a page or above one. A Lisp query says the
    invoke that asks (protocol version 20), whose principal it is answered for
    (SEC-0146).

### Local access, schemes and windows

- **R30.** No `file:` page is shown by WebKit: the navigation policy refuses `file:` in
  every frame (`spec/web/browser#R11`), including the navigation WebKit starts when a file
  is dropped on a view; a file dropped on a page's file input is given to that page, which
  is the owner's act. edom registers no URL scheme with WebKit and has no internal
  (`edom:`) pages.
- **R31.** No page opens another application: `mailto:`, `tel:`, `facetime:`, an App
  Store link, an application's own scheme, and every scheme but those of
  `spec/web/browser#R11` are refused with the message there; nothing is passed to
  `NSWorkspace` or Launch Services from a page. The owner opens a page elsewhere with
  R103's command.
- **R32.** The pasteboard. A page reads the pasteboard only through WebKit's own paste
  menu, which only the owner's pointer chooses (edom implements no delegate that grants
  it). What a page writes there (in a gesture, R7) is taken on the kill ring as text from
  another application is (SEC-0051), so SEC-0055 applies when it is yanked into a
  terminal.
- **R33.** A Command-click opens a link in a new buffer (`spec/web/browser#R16`) only if
  the host saw a real Command-click (a left mouse-down with Command, from the window
  server) on that view in the last 1 s, monotonic; a page opens at most 5 buffers this way
  in 10 s. Otherwise the navigation is decided as a plain one.
- **R34.** The user agent's application name names the Safari version of the WebKit edom
  runs with (read from the system at start), not a fixed one, so that edom's pages are
  told apart from Safari's by no more than WebKit itself tells.

### Permissions

- **R35.** What a page can get, by kind: camera and microphone nothing (no usage
  descriptions, so WebKit offers no `navigator.mediaDevices`, SEC-0053); geolocation
  nothing (WebKit refuses without a delegate); notifications `denied` (WV-0030); device
  motion asked (`spec/web/browser#R106`); screen capture (`getDisplayMedia`) nothing,
  which MUST be checked by a windowed test; persistent storage as WebKit decides; Web
  Authentication (passkeys) nothing (the bundle has no web-browser public-key-credential
  entitlement, WV-0076; R103 is the way round); the full screen as R102 says. Only the owner's typed key answers a question (`spec/web/browser#R152`).

### Web extensions

- **R36.** An extension's background content and its own pages MUST NOT reach a local
  host unless the owner granted a match pattern for that host: they get the local network
  guard as page views do, or the host refuses their loads of local hosts.
- **R37.** An extension whose version changed since the owner enabled it MUST NOT be
  given a permission or match pattern it did not have, until the owner answers, as at
  enabling (`spec/web/browser#R134`), a question naming what is new; until then it runs
  with what it had.
- **R38.** An extension has no channel to edom: no native messaging, no reading of edom's
  files or state, no controller of another profile, and no page of `private` unless
  allowed (SEC-0061, `spec/web/browser#R135`).

### The engine

- **R39.** `web-page-info` MUST also say the WebKit version the view runs
  (`WebKit <version>`): WebKit is the system's, and the owner's macOS and Safari updates
  are edom's engine updates. edom ships no engine and cannot patch one.
- **R40.** Lockdown for private pages (§10 Q10). While `web-private-lockdown` is on (the
  default), every view of a `private` page, and every window such a page opens, is made
  with `WKWebpagePreferences.lockdownModeEnabled` (no JavaScript JIT, fewer web fonts,
  media and image formats, no WebGL and other APIs, as Lockdown Mode limits Safari).
  `WebViews::settings` reports it (`lockdown`). Turning the setting off applies to views
  made after it.

### Hardening, fourth pass (2026-11-22)

- **R41.** A question waits for its document, not only its buffer. A question R17 keeps
  waiting is the document's that asked it: when the page's main frame has committed
  another document before the question is asked, it MUST be refused (R153's answer) with
  `<origin> asked from a page that has gone: refused`, never asked over the document that
  replaced it. (A media or motion question does not stop the page's scripts, so the page,
  a redirect or the owner can navigate while it waits.)
- **R42.** A question asked because its window was just selected is one the owner did not
  ask for. When a waiting question (R17) is asked because its page's window became the
  selected one (a window command, a click on the page, another frame given the keyboard),
  its prompt MUST ignore keys typed within the question delay of its being seen, as a
  prompt the owner's key did not open does (`spec/input/minibuffer#R76`), whatever the
  question's kind: the keys the owner typed to go to the page, or typed on after the
  window switch, never answer it. A frame given the keyboard by macOS MUST ask the
  question waiting for its selected window as a click does (`Editor::web_ask_waiting`).
- **R43.** R21's question is a page's question. It MUST be asked as R17 asks one (only
  while the page is the selected window's buffer; refused at once from a page no window
  shows) and under R108 and R151's bounds, and at most one per page waits. After `n`, the
  same origin's navigations to the same host in that profile are refused without asking
  for the rest of the run (said once per R151's window), so that a page that navigates in a
  loop cannot keep the minibuffer.
- **R44.** What is made from a page is read and kept as the page. The reader's buffer
  (`spec/web/browser#R114`), a PDF buffer made from a page (`spec/web/pdf#R120`), and
  field-edit buffers are the page's for R28 and R29: a principal other than the owner reads
  them only as it may read the page, and one made from a `private` page is of `private` (no
  history entry, no session entry, read by no principal but the owner). A command that
  copies a page's text, URL or selection into a buffer or the kill ring (`web-reader`,
  `web-yank-text`, `web-copy-url`, `web-copy`, visual state's `y`) MUST be refused to a
  principal that may not read that page, with R29's messages; the owner's key running it is
  the owner's act.
- **R45.** Downloads waiting for R24's question are shared by page: a page has at most 3
  waiting (of R24's 32), and a later one of that page is not kept (`<name> was not kept:
  too many downloads wait for an answer`), so that a page that starts downloads in a loop
  (`spec/web/browser` D10) never takes the place of another page's download, whose bytes
  R24 would otherwise remove unasked.
- **R46.** A secret field of a page gets secure input. While a page has the keyboard and
  its focused field is secret (R6), the shell MUST have macOS's secure event input on, as
  for a secret prompt (`spec/shell/app#R110`), and off again when the field loses the
  focus or the page the keyboard. WebKit turns it on by itself only for a `type=password`
  field of a view that is first responder; a field masked by `-webkit-text-security` gets
  nothing from WebKit.
- **R47.** Input methods in a page's fields. Keys given to the view (`spec/web/browser#R50`)
  reach WebKit's own text input, not edom's key path (`spec/input/keymaps#R74` keeps the
  system's input methods off in edom's windows). Whether a system input method (Japanese,
  Chinese, Korean) and a dead key (Option-e then e) compose in a page's field, and whether
  a key edom keeps (R50's kept layer, `ESC`) arriving mid-composition commits, cancels or
  breaks it, MUST be established by a windowed test and written in §7.


Browser checks (2026-11-24):

- **R48.** In a run that seals its cookies, the history file (spec/web/browser.md §5) MUST
  be encrypted with a key derived from the cookie key, as the jars are (Q8): the history
  waits for the key (`Editor::history_wait_for_seal`, before `set_history_file`) and is
  neither read nor written until it comes; what is visited, deleted or cleared meanwhile
  is done over the file's pages once it is read, so nothing forgotten comes back. A plain
  file of an older build MUST be read once, while no encrypted history was ever written
  with the key, and written again encrypted at once; after that a plain file MUST NOT be
  taken (`it is not encrypted, and edom wrote it encrypted`) nor written over.
  - The migration MUST NOT lose the plain history: before the encrypted file is written
    the plain file MUST be copied to `history.plain.bak` beside it (`0600`; an existing
    copy is kept, not replaced), and if it cannot be, nothing is migrated (the file is kept
    as it is, `history-error`). The copy MUST stay until a later run has read the encrypted
    file back; that read removes it. A run killed between the copy and the encrypted write,
    or after the write, loses nothing: the next run migrates again from the plain file, or
    reads the encrypted one.
  - An encrypted file that does not open with the run's key (changed, another key, an older
    copy, garbled) MUST be moved aside to `history.unopened` (then `.1`, `.2`, ...; never
    over a file), never written over; a new history is begun, and the echo area says
    `The history in FILE did not open (WHY): it was moved to ASIDE and a new one begun`,
    adding, when the plain copy is there, `; the history from before it was encrypted is
    in BAK: M-x history-restore-backup takes its pages back`. `history-restore-backup`
    MUST merge the copy's pages into the history (a page there already keeps the later
    visit and the larger count). One of a newer edom is left where it is (R194). If it
    cannot be moved, it is left as it is and the history kept for the run.
  - Any history file while the key is refused MUST be left as it is and the history kept
    for the run (`history-error`). A run with no key (no web views, scripts, tests) reads and writes it
  plain, and leaves an encrypted one as it is (`it is encrypted with the cookie key, which
  this run does not have`). Older builds read the encrypted file as not UTF-8 and leave it
  (spec/web/browser.md#R194).
- **R49.** An extension's sites (Q6). Enabling an extension that asks for sites MUST offer
  `y` (all it asks for, every site among them), `s` (its permissions, and no site until
  the owner allows each) and `n`; `web-extension-allow-site` (owner-only, in a page)
  MUST ask, for a chosen enabled extension, `Let NAME read and change the pages of
  SCHEME://HOST/* (y), of every site it asks for (every), or of neither (n)?`, owner's
  keys only; a yes is kept in the extensions file as a granted pattern and the extension
  is started again with it.

Eighth pass (2026-11-24):

- **R50.** *Clearing the history clears its copies.* `clear-history` of all entries MUST
  also remove `history.plain.bak` (R48's plain copy, every page visited before the
  history was encrypted, in plain text); with a number of days it MUST drop those pages
  from the copy or remove it. `history-restore-backup` MUST NOT take back a page cleared
  or deleted (`history-delete`) after the copy was made, and is the owner's: it MUST be
  refused to guarded principals and remote control (`effect-denied`), since it puts
  forgotten pages back (D38).
- **R51.** *A history moved aside can be taken back.* An encrypted history moved aside
  because it is an older copy (R48: a backup of the edom directory put back, or the
  Keychain's record written before the file reached the disk at a power loss) MUST be
  readable by the owner on request, as R199's site data backups are (an older generation
  taken because the owner asked for it by name, SEC-0080): a command MUST merge the pages
  of a `history.unopened` file that opens with the run's key into the history, as
  `history-restore-backup` merges the plain copy's (D39).

### Ninth pass (2026-11-24)

- **R52.** *A query is answered for the code that asks.* A Lisp `query` MUST be answered
  for the principal whose code sends it, as every other request is (SEC-0091): the
  package the runtime says runs when that is not the owner (a guarded package's timer,
  hook function or advice inside another's invoke), remote control for the code of its
  `eval`, else the principal of the live invoke it names, else the runtime's floor
  (`(unknown)` in a sandbox). An invoke of the owner's plumbing (`remote-control-eval`,
  `timer-event-handler`, a hook's or a mode body's runner) MUST NOT lend the owner's
  reading to the code it runs. The tests of R29 and `spec/web/browser#R187` MUST send
  their queries through the Lisp host (`LispHost`'s `query`) for each of these callers,
  remote control's `eval` included, not set the principal inside the core (D42).
- **R53.** *Deleting reaches every copy taken back.* `history-delete` and `clear-history`
  with a number of days MUST leave no page that `history-restore-backup` can take back
  from any file it reads: the plain copy (R50) and every history set aside
  (`history.unopened[.N]`, R51). Since a set-aside history may not open in this run, the
  command MUST instead skip, when it merges a set-aside history, the pages deleted or
  cleared after that history was set aside (a list of what was forgotten since, kept
  with the history), or say before merging that pages deleted since may come back (D43).

### Tenth pass (2026-11-24)

- **R54.** *Every door a reader comes through is held to R29.* R29 holds for every way a
  principal other than the owner can read a page's text, nodes, URL, title or field-edit
  buffers, not only for a Lisp `query`: remote control's socket `query` (`buffer`,
  `buffers`) is held to it as its `eval` is
  ([remote-control](../platform/remote-control.md#R124)), and so is any read added
  later (an event, a reply, an export). A door that cannot tell who reads MUST refuse.
- **R55.** *A page grant is checked against the committed site.* The site R29's `page`
  grant is checked against MUST be the host of the URL the shown document was committed
  from as edom knows it: WebKit's committed URL, from the navigation delegate's
  `didCommitNavigation`, for a web view's page; the response's URL for a page edom
  fetched. The URL the page's script reports (`meta`, a `pushState`) MUST NOT change it; a
  page with no committed document is no site's (principals R86).

- **R56.** *A committed page is no site's until its document is shown.* From the commit
  of a navigation until a snapshot of the committed document replaces the mirror, the
  page's reading (its text, its fields, R29's reads) MUST be refused to every principal
  other than the owner: the old document's nodes are not the new site's.
- **R57.** *A page grant names a scheme and port.* A `page` grant MUST cover the scheme and
  port of the site it was granted for (the default port when none is given), so a grant for
  `https://example.org` covers neither `http://example.org` nor another port of
  `localhost`.

### Twelfth pass (2026-11-28): edom's own browser layer

- **R58.** *A page starts no hints.* The page's word that a hint's element moved
  (`(moved DOC)`, R8) MUST start hints again only as the answer to the hint the owner
  chose on that page and document, once, and only while that page is the current buffer.
  Hints turn on a layer whose keys every buffer's keys go to (`web-hint-key`) and a chosen
  label is clicked with an evaluation, which gives the page activation (R7); a word the
  page says unasked, from the page in front or one in the background, MUST change nothing.
- **R59.** *A script moves the address within its origin.* The address the page's script
  reports (`(meta DOC URL TITLE)`, after `pushState` or a fragment change) MUST change the
  bar, the buffer's name and the history only when it is of the origin of the document
  WebKit committed (R55), as `pushState` is; while the committed document has no origin of
  its own (`about:blank`) any address is taken. One of another origin is a content
  process's lie and MUST be ignored (the title still moves).
- **R60.** *What has no local address of its own does not reach the network.* For R21, a
  `blob:` document comes from its inner origin, and a navigation whose page has no address
  (a tab an extension opened blank and then sent on, an `about:` document no page opened)
  to a local host is refused with `Refused a navigation to <url> on your network from a
  page with no address`, not let through. A tab an extension opens (`tabs.create`) is not
  the owner's load: one on a local host is refused (`<extension> may not open a page on
  your network: <url>`) unless the owner granted the extension a match pattern that names
  that host itself (no wildcard; `<all_urls>` names none), as R36 has it.
- **R61.** *A page's navigation is never edom's load.* A page-started navigation that
  HTTPS first upgrades (R19), or its `http:` fallback, MUST NOT be loaded with
  `WebCommand::Open` while the page's document has committed: WebKit sends edom's load as
  the owner's (`Sec-Fetch-Site: none`, no `Referer`, the site's `SameSite=Strict`
  cookies), and a page chooses when its mirror is not current (it navigates from an
  inline script during its load). The `https:` URL waits for the snapshot that makes the
  mirror current and is then told to that document (`replace`); a commit before it drops
  it. A window a page opened that has no document yet goes to the `http:` URL as the page
  made it (WebKit upgrades the hosts it knows, as in Safari), and in `private` is refused
  (`A private page's window may not go to <url> over http: refused`). Only the redirect
  of an owner's load in a view that has shown nothing is upgraded with edom's load.

- **R62.** *A page takes no name of edom's own.* A page's buffer named after its title or
  URL (R15) whose name starts with `*` MUST get ` <host>` appended even when no buffer has
  that name: edom's own buffers (`*grants*`, `*trusted directories*`, `*remote-control*`,
  `*Packages*`, `*Bookmarks*`, `*web site data*`, ...) are found by name and written into
  or killed by the commands that show them, whether or not they exist yet.

- **R63.** *A page's selection is taken when asked for.* The page's `(sel DOC 1 TEXT)`
  MUST be taken only as the answer to an owner's `web-select-yank` not answered yet, and
  `(sel DOC 0 ...)` (no cursor in view: marks are asked for) only after the owner started
  visual state on the page (or chose a mark that selects), once; a commit forgets both.
  `web-select-yank` copies the page's text and MUST be refused, as R44's commands are, to
  a principal that may not read the page.

- **R64.** *An extension's name hides nothing.* An extension's name (its manifest's, its
  author's choice) MUST be shown in every question and message at most 40 characters,
  without format characters and with controls as spaces (`shown_name`), so that what a
  question says after it (the team that signed it, the permissions and sites it asks for)
  is seen.
- **R65.** *A download's name says nothing of where it comes from.* R24's question MUST
  name the page's host before the file's name, and show that name with runs of white
  space as one and at most 60 characters (the input holds it whole): `From <host>, save
  <name> to: `.

- **R66.** *A link opened in a buffer of its own is still the page's.* A link of a
  public page to a local host that the owner opens in a new buffer (Command-click, R33;
  `F`, `web-hint-new-buffer`) MUST be asked about as R21 asks for a window the page opens
  there (`y` opens the buffer), not loaded as the owner's own: the owner chose a label or
  a link, the page chose where it goes. So MUST a PDF buffer's link to a local host
  (`pdf_follow_url`), whatever its text, unless the PDF was downloaded from a local host
  itself: "The PDF's link opens URL on your network: y / n ", owner-only, `y` opens it,
  anything else says "Not followed" (SEC-0176). A PDF has no origin to remember a yes by,
  so each such link is asked about.

- **R67.** *Back and forward lend the owner's load to their entry only.* The navigation
  R21 takes as the owner's after back, forward or a reload MUST be of the origin of the
  history entry gone to (the page's address for a reload; every entry's origin when the
  entry is not known), not any navigation: when the view goes to an entry within its
  document (a `pushState` entry), WebKit decides no navigation and the mark would
  otherwise stay for the page's next one.

- **R68.** *A link from outside is shown as a page's address.* What edom says of a URL
  another application opens (`Opened <url> for another application`), the buffer
  `browse_in_new_buffer` makes before its page commits, and `Loading <url>...` MUST show
  the URL as R12 does (`shown_url`: no user name or password, the host in ASCII).

- **R69.** *The page script believes WebKit's events, not the page's.* edom's script
  MUST act on `pageshow`, `focusin` and `focusout` only when WebKit sent them
  (`isTrusted`): one the page dispatches neither renames the document and sends a whole
  snapshot nor posts a focus message. A click gives the page the keyboard
  (`spec/web/browser#R175`) only for a field that can be seen: not hidden or transparent
  (`checkVisibility` with `opacityProperty` and `visibilityProperty`), at least 2 by 2
  CSS px and at least partly in the viewport, so that a field laid over everything at
  opacity 0, or kept off-screen as the control of a label that holds the click, does not
  take every click.

- **R70.** *A frame with no origin gets no permission.* A permission question (motion,
  media) from a frame whose origin names no host (R18's) MUST be refused without asking
  (`a frame with no origin in <page host> asked for <kinds>: refused`), and no `always`
  kept for it: every such frame would share one key, `://`.

- **R71.** *A download waits where only the owner reads it.* The host's temporary
  directory for downloads (`edom-downloads` in the temporary directory) and each
  download's own directory in it MUST be `0700`; a link, or a directory that cannot be
  made the owner's alone, at `edom-downloads` MUST NOT be followed (the download then has
  nowhere to go and fails); the name is cut to at most 240 bytes, at a character.

- **R72.** *What a private page left behind is said privately to its end.* What edom says
  of a private page's work that ends after the page's event (a download's copy to another
  volume, `Downloaded <path>` or `<name> was downloaded but not kept`; a PDF the host could
  not fetch for edom's view, `The PDF <url> could not be downloaded: <why>`) MUST stay out
  of `*Messages*` as R28 has it, and a URL in it is shown as R12 shows it.

- **R73.** *A panic's record names no page.* What a panic said MUST be written to the
  shell's log (`~/Library/Logs/edom/edom-shell.log`) without the addresses in it, as every
  other line of the log is (`without_urls`): a panic's message may quote a page's URL or
  text (Rust's own string-slicing panic quotes up to 256 bytes of the string).

- **R74.** *The page script reads the document's own properties.* edom's script MUST read
  `activeElement`, `title` and `documentElement` through `Document.prototype`'s getters,
  taken at document start, never as `document.<name>`: a form or image the page names
  `activeElement` overrides the document's own property in every world, edom's included,
  which would report a focused password field as no field (R46's secure input off), or,
  named `title`, stop the mirror. The focus message's secret flag MUST be R6's test of any
  editable element, a `contenteditable` the page draws masked included, not of `input`
  and `textarea` only.

### Thirteenth pass (2026-11-28): the twelfth pass's fixes attacked, and fresh classes

- **R75.** *A redirect is never anyone's own load.* The `https:` upgrade (R19) of a
  main-frame navigation decided while another of the same view is on its way (a server
  redirect: `WebPage::provisional` is set, or the view has committed nothing) MUST NOT be
  told to the document shown, which did not start it, nor loaded with `WebCommand::Open`,
  which WebKit sends as the owner's. It goes on over `http:` as WebKit sends it (WebKit
  upgrades the hosts it knows, as in Safari), and in `private` it is refused (`A redirect
  to <url> over http: refused`). R61's last sentence is withdrawn.
- **R76.** *A page leaving its field gives the owner's keys back only as his act.* A
  `(focus DOC 0 ...)` that no owner key or click caused within the question delay (R42)
  MUST NOT take the page out of typing state into a state where letters run commands;
  and `web-paste` from normal state MUST NOT paste into a field the page itself blurred
  (`lastEditable` is forgotten on a `focusout` the owner did not cause). A page's
  `field.blur()` makes a trusted `focusout`, as its `focus()` makes a trusted `focusin`
  (`spec/web/browser#R175`).
- **R77.** *A click gives the keyboard only where the owner can see it went.* R69's test
  MUST also refuse a field whose opacity, its own times its ancestors', is under 0.1, a
  field whose text, background, border and caret are all transparent, and one clipped or
  filtered to nothing (`clip-path`, `filter: opacity()`); and since no CSS test is
  complete, a click that gives a page's field the keyboard while edom's own keys act
  (evil normal state) MUST be said (`Typing into <host>'s field`, and the mode line's
  insert state).
- **R78.** *A page sets the pace of none of edom's work.* edom's script MUST act on
  `popstate` and `hashchange` only when WebKit sent them (`isTrusted`), and send at most
  one `focus` and one `meta` message per flush interval (the latest state, coalesced),
  whatever events cause them; the core MUST apply a page's messages within a time budget
  per poll (`web_poll`), carrying the rest over, and take at most a bounded number of
  title changes per second from a document.
- **R79.** *A download is from the page that started it.* R65's `<host>` MUST be the host
  of the page's URL when the download began (the host's `Download::page`, carried on
  `Event::Downloaded`, a private page's included), not the page shown when it ended; a
  download whose own URL is of another site names both (`From <page host> (file from
  <host>), save ...`).
- **R80.** *R21's yes lets the page's navigation go as the page's.* The `y` to R21's
  question MUST let the next navigation from the document that asked, to that URL,
  through as the page's own (unmarked, as R61 tells a document rather than loading), not
  load it with `WebCommand::Open` or `browse_in_new_buffer` as edom's load; when the
  buffer has committed another document since the question, the `y` loads nothing.
- **R81.** *R21's yes names one origin.* What `y` keeps for the run (`local_allowed`)
  MUST be per profile, source origin and target origin (scheme, host and port), not the
  target host: a yes for `http://localhost:3000/` is not one for `localhost:631`.
- **R82.** *A document with no origin borrows its opener's only.* R59's exception MUST
  take, while the committed document has no origin of its own (`about:blank`, a `file:`
  document) or none has committed, only an address of the origin of the page that opened
  the view (`WebPage::opener`); with no opener, none. The address R21 takes as a
  navigation's source (`web_navigation_source`) is never one the script reported.
- **R83.** *A `file:` link is a local path.* A `file:` URL from a page, a PDF or another
  application MUST be taken as a local path, never as a remote name, even when its text
  looks remote (`spec/core/remote-files#R6`, `#R161`): `file:///ssh:host:/x` connects
  nowhere and is refused as naming no path here (`<path> is a file on another machine,
  not a path here`).
- **R84.** *A folder upload says it is one.* An upload question for a directory
  (`webkitdirectory`) MUST say so (`<origin><frame> wants a folder, every file in it:`),
  start at the page's last folder
  or the downloads directory, and its answer MUST be typed: an input left as it started
  sends nothing, and the home directory, one of its parents or `/` is never sent. What is
  sent is said with its count (`Uploading the folder <dir> and everything in it (<n>
  files) to <origin>`, at most 10,000 counted); `Uploading <path> to <origin>` names the
  origin of the frame that asked.
- **R85.** *An extension signed by another team is another extension.* When an
  extension's signing team changes and the owner enables it again, it MUST get a fresh
  unique identifier (WebKit's storage of the old one is not its), be off in private pages
  until R49 asks again, keep no earlier answers, and the question MUST say `now signed by
  team <new>, not <old> as when you enabled it`.
- **R86.** *An extension's tab goes where its own tabs may.* A tab load an extension asks
  for (`tabs.update`, `loadURL:forWebExtensionContext:`) MUST be checked as R60 checks
  `tabs.create`, whatever the tab shows, and never asked about as that page's own
  question; only `http:`, `https:`, `about:blank` and the extension's own pages reach
  `loadRequest`.
- **R87.** *An extension's question puts every site first.* A question that grants match
  patterns MUST say `every site` first when any pattern's host is `*` (`*://*/*`,
  `https://*/*`, `http://*/*`, `<all_urls>`), list wildcard patterns before named hosts,
  and never let `and N more` stand for a wildcard pattern or for `tabs`, `cookies`,
  `webRequest`, `webNavigation`, `scripting` or `nativeMessaging`; the URLs a question
  names are shown as the pattern a `y` grants (`<scheme>://<host>/*`), each through
  `shown_name` at most 60 characters.
- **R88.** *Every message that names an extension names it as R64 shows it.* Every
  message, not only questions, MUST show an extension's or its bundle's name through
  `shown_name` at most 40 characters (`web_extension_name`), so that what follows (a
  changed team) is seen; a chooser of extensions (`web-extension-popup`) tells them apart
  by identifier as the other choosers do.
- **R89.** *The extensions and permissions files are taken only sealed.* The enabled
  extensions file and the kept page permissions MUST be read as the grants file is
  (`Vault::open_new`): a plain file planted where none sealed was ever written is not
  taken (or is taken once and sealed, as the trusted directories were).
- **R90.** *Every address edom says is shown as R12 shows it.* Every message and question
  that names a page's, a link's or a download's URL (`<url> did not load`, `Downloading
  <url> failed`, `Cannot open <url>`, `Loading <url> in the <profile> profile`, `Open
  <url>? <why>`, `Following <url>`, `Opened <url>`, `Follow <url>?`) MUST use `shown_url`.
- **R91.** *A link of a page edom draws is a page's link.* A link of a page edom draws
  itself (the reader, a page without the web view) to a local host, from a page whose
  address is public, MUST be asked about as R66 asks: each time (as a PDF's link, the
  fetch keeps no cookies to remember a yes by), with R21's question, owner-only; only `y`
  follows it, and anything else says R21's refusal.
- **R92.** *A question waits for the owner to stop typing.* A guarded prompt's delay
  (R42, `typed_ahead_of_question`) MUST start again at each key typed ahead of it, until
  the owner has typed nothing for the delay.
- **R93.** *A page opens few windows.* A page MUST open at most 5 windows in 10 s
  (R33's bound) through `createWebView`; more are refused (nil) and said once per
  interval.
- **R94.** *A private fetch is private when it was sent.* Whether a PDF fetch for edom's
  view (and any other work that ends after its page) is private MUST be recorded when it
  starts and used with `privately_if`, not read from a page that may be gone.
- **R95.** *A panic's record keeps no page's text.* R73 MUST hold for a page's text too:
  a panic's record keeps its location and kind, not a message that may quote a title or
  a field's text (Rust's slicing panic quotes 256 bytes of its string).
- **R96.** *A window has no address before its document.* Until the view of a window a
  page opened commits a document, its address MUST be shown as R13 shows an opened
  `about:blank` (the opener's host): the URL it was opened on is shown only as what is
  loading, never as `Page::url`, the bar's address or the buffer's name.
- **R97.** *A capture takes the owner's PDF.* A PDF capture (`web-save-next-pdf`,
  `helia-fetch-pdf`) MUST take only a main-frame PDF of the page it was armed on, and end
  at its first PDF of either type (`application/pdf`, `application/x-pdf`).
- **R98.** *An open question goes with its document.* When the page's main frame commits
  another document while one of its questions is open in the minibuffer, the prompt MUST
  be closed and the question refused with R41's message: the owner never answers with
  another site on screen.
- **R99.** *Sealing reads the file it listed.* Sealing a profile's site data
  (`webview/src/sitedata.rs`, `write_entries`) MUST open each file listed without following
  a link at its name (`O_NOFOLLOW`, and `O_NONBLOCK` against a FIFO), and seal it only if
  what was opened is a regular file with one name and the device and inode the listing saw;
  any other is left out and counted as skipped. A directory MUST be gone into only if it
  is still the directory listed. WebKit's storage process writes that directory: compromised,
  it could swap in a link, or hard-link one of the owner's files there, between the listing
  and the read, and edom would seal the owner's file and restore it into the directory at
  the next start, where the page's origin reads it.

### Fourteenth round (2026-11-28): the thirteenth pass's leftovers

- **R100.** *A link opened in a buffer of its own is the page's navigation.* A link of a
  page that the owner opens in a buffer of its own (Command-click, R33; `F`; the `y` to
  R21's question for a window the page opens, and to R66's for such a link) MUST be opened
  by the page's document as a window (`__edom.openLink(doc, url)`, `window.open(url,
  '_blank', 'noopener')` in edom's world, sent as the `Eval` of the owner's act, R7),
  never loaded with `WebCommand::Open`, so that WebKit sends it as Safari sends a
  Command-click's tab: `Sec-Fetch-Site` from the page's site to the link's, the link's
  `SameSite=Strict` cookies left out where that is `cross-site`, and the page as the
  referrer under its referrer policy. The host's window for it (`createWebView`) is the
  new buffer, left behind unless Command-Shift was held, and counted by R33, not by R93;
  its navigation is a window's of that page for R21. The owner's `http:` link is opened
  as its `https:` address first (R19) unless its host is known not to have one; if that
  fails, edom asks R101's question, and on `y` does not load the `http:` link as its own
  but says `<https url> did not load (<why>); open the link again to load <http url> over
  http, which is not secure`, and the link opened again goes over `http:`, still as the
  page's. A document with no
  script of edom's (WebKit's PDF, image and text documents) opens none: `Cannot open
  <url> in a buffer of its own from this document`. A link that is not `http:` or
  `https:` is opened as before. Verified in a window with a local server (SEC-0178): from
  `http://127.0.0.1:<port>/`, a Command-click's and an `F`'s link to
  `http://localhost:<port>/` arrive with `Sec-Fetch-Site: cross-site`, the `Lax` cookie
  only and `Referer: http://127.0.0.1:<port>/`; the owner's own load of the same address
  arrives with `Sec-Fetch-Site: none`, the `Strict` and the `Lax` cookie and no referrer.
  (A load of edom's is no site's: one click on a hostile link would send the target its
  `Strict` cookies, a forged request.)

### HTTPS-only (2026-11-30, decision 0190)

- **R101.** *Plain `http:` only on the owner's yes.* In every profile, a main-frame
  navigation to `http:` that HTTPS first upgrades (`spec/web/browser#R12`: a typed or
  pasted URL, a host typed without a scheme, a page's link, the owner's link in a buffer
  of its own, a URL another application hands edom) MUST NOT be loaded over `http:`
  unless the owner answered `y` to `<host> has no secure connection; load it over plain
  http? (y/n) ` after its `https:` attempt failed or was sent back to `http:`
  (`spec/web/browser#R13`). The question is asked in the minibuffer (R16), owner only
  (Lisp, packages and pages cannot answer it), and names the host as R10 does and nothing
  a page chose (no user name, path or title). The yes MUST last only for that host in
  that profile for the rest of the run: it is never written to disk, and `private` never
  has one (a private page is never loaded over `http:`, `spec/web/browser#R13`). A host
  that has served the profile over `https:` (`spec/web/browser#R14`) is not asked about:
  its failure stops the load. Exempt, as `spec/web/browser#R12` leaves them: loopback,
  `localhost`, `.local`, `.localhost`, single labels and the home network's addresses and
  names (`net::is_local_host`), loaded over `http:` without a question. Not covered:
  subresources (WebKit's `upgradeKnownHostsToHTTPS` stays the rule, R1), a server's
  redirect to another host's `http:` and a window a page opens (R75: there is no one's
  own load to make instead), and `http:` on an explicit port or a public address, which
  are not upgraded (the bar says `not secure`).
- **R102.** *A page that fills the screen.* While `web-fullscreen` is on (the default), a
  page MAY fill the screen with an element of its own (`requestFullscreen`), which WebKit
  allows only with activation (R7); off, no view made after it is set can.
  - It covers the line of death (R16), so while it does, edom MUST say so where the page
    cannot reach: a label of edom's own over the web view, in WebKit's full screen window,
    `<host> fills the screen. ESC leaves.` for 4 s, the host in ASCII (R10) and, past 80
    characters, its end.
  - The keys go to the page meanwhile, but for `ESC`, which WebKit takes to leave.
  - A question of the page (R17) MUST bring it back into the window first, since it is
    asked there. So MUST its buffer no longer being shown, or its view being removed.
  - The host MUST NOT size, move or hide the web view from when WebKit starts to take it
    out of the window until it has put it back.
- **R103.** *A page opened in another browser.* `web-browse-with-external-browser` opens
  the page's URL (R13's) in the application whose bundle identifier `web-external-browser`
  holds (letters, digits, `-` and `.`, with a `.`; anything else is refused when set).
  - Only `http:` and `https:` URLs, checked in the core and again by the host. Only the
    owner runs it (`effect-denied` to every principal, as `spec/web/browser#R206`), and
    no page, link, redirect or message leads to it.
  - On `https://appleid.apple.com/auth/authorize`, Apple's sign-in, it opens the last page
    of the view's history before it, else the page that opened the window: a sign-in is
    finished in the browser that began it. When Apple's page has loaded, the echo area says
    `Touch ID for Apple sign-in works only in Safari: & opens the page you came from
    there`.

## 5. State and persistence

Nothing of its own. R23 adds an extended attribute to downloads; R27 empties the HTTPS
hosts file (`spec/web/browser` §5) with the history.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| echo | `<origin> sent a form to <url> over http: refused` | R19 |
| echo | `The page moved what that hint was on` | R8 |
| echo | `<origin> has a question: select its window to answer` | R17 |
| echo | `<origin> asked from a page no window shows: refused` | R17 |
| question | `<origin> wants to open <url> on your network: y / n ` | R21 |
| echo | `Refused <origin>'s navigation to <url> on your network` | R21 |
| echo | `Opening <url> in edom's PDF view` | R22 |
| echo | `The PDF <url> could not be downloaded: it is not a PDF` | R22 |
| question | `From <host>, save <name> to: ` | R24, R65 |
| echo | `<name> was not kept` | R24 |
| `effect-denied` | `<principal> may not read the web pages of <host> unless you allow it` | R29 |
| `effect-denied` | `<principal> may not read a private page` | R29 |
| echo | `<host> opened too many buffers at once: not opened` | R33 |
| echo | `<origin> asked from a page that has gone: refused` | R41 |
| `effect-denied` | R29's messages, for a command that copies from a page | R44 |
| echo | `<name> was not kept: too many downloads wait for an answer` | R24, R45 |
| echo | `A private page's window may not go to <url> over http: refused` | R61 |
| echo | `Refused a navigation to <url> on your network from a page with no address` | R60 |
| error | `<extension> may not open a page on your network: <url>` | R60, R86 |
| error | `Cannot open <url> for an extension` | R60, R86 |
| echo | `Opening <url> in a new buffer`, then `Opened in a new buffer: <url>` | R100 |
| echo | `Cannot open <url> in a buffer of its own from this document` | R100 |
| echo | `<https url> did not load (<why>); open the link again to load <http url> over http, which is not secure` | R100 |

## 7. Security

### What WebKit gives an embedding application, and what edom relies on

- **Processes and sandboxes.** Pages run in WebKit's WebContent processes under WebKit's
  own sandbox, whatever the application's; networking and GPU work in WebKit's
  processes. edom itself has no App Sandbox (the hardened runtime only, SEC-0052). A
  cross-site navigation of the main frame swaps processes; cross-site frames are not
  isolated in processes of their own in shipping WebKit (site isolation), so a frame and
  its page share one, as in Safari. JIT runs in the content process; Lockdown Mode, when
  the owner turns it on in System Settings, applies to edom's views too (R1).
- **The web platform's rules.** Same-origin policy, CORS, cookie `SameSite`, the
  cache and storage partitioned by top-level site, `Referrer-Policy` defaulting to
  `strict-origin-when-cross-origin`, active mixed content (scripts, styles, frames,
  fetches) blocked on `https:` pages, a window opened by script only after a gesture
  (`javaScriptCanOpenWindowsAutomatically` off), `target=_blank` implying `noopener`.
- **Transport.** Certificate checks with no way past them unless the delegate answers
  the challenge (edom answers only local pins, R20); HSTS, kept only in a persistent store
  (`default` with site data kept; `private` and an unkept `default` forget it each run,
  which the HTTPS hosts file stands in for, SEC-0054); `upgradeKnownHostsToHTTPS`.
- **Safe Browsing.** `fraudulentWebsiteWarningEnabled` is set on in every view and read
  back on (`shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows`),
  and WebKit shows its warning in the view itself. Whether the lists are consulted for a
  non-Safari application on macOS, and kept current when Safari is not run, is not
  established: that needs a known bad page on the network (WV-0031, R3, D2).
- **Tracking.** WebKit's public interface sets no third-party cookie, partitioning or
  tracking policy; every store's cookie policy reads back `allow` (all cookies, the
  default). What another site's frame may keep is established by the windowed test
  `third_party_cookies_and_storage_are_what_webkit_allows` (R25), in `default` and
  `private` in memory and in `default` on disk. Its result (2026-11-24, macOS 27, WebKit
  of the system): in every store, another site's frame keeps no cookie (neither its
  script's nor its server's `Set-Cookie`) and is sent none, not even the cookies its site
  set as a page of its own; `document.hasStorageAccess()` is `false` there; the frame's
  `localStorage` works but is partitioned (the site as a page of its own does not see
  it; the frame sees it again later); IndexedDB opens in a frame, except in a `private`
  page under Lockdown Mode, where it is not defined at all. That is WebKit's full
  third-party cookie blocking with storage partitioning, as Intelligent Tracking
  Prevention gives Safari, in an application's stores too, set by nothing of edom's.
  The blocker's
  EasyPrivacy and uBlock privacy lists block known trackers either way
  (`spec/web/browser#R117`).
- **What WebKit leaves to edom** (the embedder's part): every navigation decision
  (`spec/web/browser#R11`), the address and indicator (the bar), dialogs and permission
  questions (`core/src/web/ask.rs`), downloads and their quarantine, HTTP authentication
  (edom answers none, so a page cannot raise a sign-in dialog), cookies at rest (edom's
  sealed jars), extensions' trust and grants, and everything edom adds on the page.

### Where edom's additions open ways a plain browser does not have

- The mirror lets edom's Lisp read a page's text and non-secret field values (R29); the
  script's messages are the page's choice (R5).
- Hints are drawn in the page's own document, which can restyle and watch them (R8).
- edom's own evaluations of script give the page activation (R7).
- PDFs leave WebKit's sandbox for edom's process (R22, SEC-0099).
- HTTPS first re-issues a page's navigation as edom's own load (R19).
- Questions are asked in a minibuffer shared by every window (R17); titles name buffers
  in the namespace of edom's own buffers (R15).

## 8. Performance

None beyond `spec/web/browser.md` §8. R8's check is one `getBoundingClientRect` and one
`elementFromPoint` per chosen hint.

## 9. Conformance

Tests are in `core/tests/web.rs` unless a path is given. `shell/tests/web.rs` tests are
windowed (WV-0058).

| Rule | Test |
|---|---|
| R1 | `shell/tests/web.rs::dialogs_uploads_and_permissions_are_asked_in_the_minibuffer`, `shell/tests/web.rs::a_window_a_page_opens_gets_a_buffer_and_the_opener_stays` (fraud warnings, windows and inspectable), `shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows` (fraud warnings, known hosts, fullscreen, Lockdown Mode, in each store) |
| R25 | `shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows` (windowed) |
| R26 | `webview/src/jar.rs::tests::a_cookie_held_for_one_site_is_known_by_its_partition`, `shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows` (no cookie of a frame reaches its site's own pages) |
| R28 | `core/tests/web_security.rs::page_info_of_a_private_page_says_it_shares_the_runs_private_store` (Q7) |
| R48 | `core/tests/history.rs::the_history_is_kept_encrypted_and_a_plain_one_is_taken_once`, `core/tests/history.rs::the_plain_history_is_kept_until_the_encrypted_one_is_read_back`, `core/tests/history.rs::an_encrypted_history_that_does_not_open_is_moved_aside_and_the_copy_offered`, `core/tests/history.rs::a_history_cleared_while_the_key_comes_stays_cleared`, `core/tests/history.rs::without_the_key_the_history_file_is_left_as_it_is`, `core/tests/history.rs::a_history_waiting_for_a_key_that_will_not_come_is_read_plain`, `webview/src/jar.rs::tests::an_encrypted_file_opens_only_as_itself_and_never_older`, `shell/src/cookies.rs::tests::the_apps_seal_encrypts_the_history` |
| R49 | `core/tests/web_extensions.rs::an_extension_gets_a_site_only_when_the_owner_allows_it` |
| R50 | `core/tests/history.rs::clearing_or_deleting_reaches_the_plain_copy`, `core/tests/principals.rs::only_the_owner_puts_back_an_earlier_copy_of_his_kept_state` |
| R51 | `core/tests/history.rs::an_older_history_moved_aside_is_taken_back_on_request`, `webview/src/jar.rs::tests::an_encrypted_file_opens_only_as_itself_and_never_older` |
| R54 | `tests/integration/tests/boundary.rs::remote_controls_socket_reads_what_its_eval_may` |
| R30, R31 | `every_navigation_of_a_view_passes_the_check` (the schemes; a dropped file is unchecked) |
| R6 | `shell/tests/web.rs::secrets_in_forms_stay_in_the_page` (windowed) |
| R7 | `core/tests/web_security.rs::the_core_gives_a_page_no_activation_of_its_own_accord` |
| R8 | `core/tests/web_security.rs::a_hint_whose_element_moved_activates_nothing` |
| R11 | `engine/src/bar.rs::tests::a_long_host_keeps_its_registrable_domain` (the 64-character bound) |
| R12 | `core/tests/web_security.rs::userinfo_is_never_shown_as_part_of_an_address` |
| R13 | `core/tests/web_security.rs::a_blob_page_shows_the_origin_it_belongs_to` |
| R14 | `core/tests/web_security.rs::a_pinned_certificate_is_not_shown_as_a_trusted_one` |
| R15 | `core/tests/web_security.rs::a_pages_title_does_not_name_it_like_another_buffer` |
| R17 | `core/tests/web_security.rs::a_page_asks_only_from_the_selected_window` |
| R19 | `core/tests/web_security.rs::https_first_upgrades_a_pages_navigation_as_the_pages_own` |
| R21 | `core/tests/web_security.rs::a_public_page_reaches_a_local_host_only_with_the_owners_yes` |
| R22 | `core/tests/pdf.rs::a_pages_pdf_opens_in_edoms_view_only_when_the_owner_asks`, `webview/src/pdf.rs::tests::a_pages_pdf_is_shown_by_webkit_unless_captured`, `shell/tests/web.rs::a_pdf_from_a_page_opens_in_a_pdf_buffer_with_a_cursor` (windowed) |
| R23 | `webview/src/mac.rs::quarantine_tests::a_download_is_quarantined`, `webview/src/mac.rs::quarantine_tests::a_download_says_where_it_came_from` |
| R24 | `core/tests/web_security.rs::every_download_asks_where_to_save_it`, `shell/tests/web.rs::attachments_and_a_captured_pdf_are_downloaded` (windowed) |
| R27 | `core/tests/web_security.rs::the_https_hosts_are_no_visit_log_and_go_with_the_history` |
| R29 | `core/tests/web_security.rs::a_guarded_package_reads_a_page_only_with_a_grant_for_its_site`, `lisp-host/src/host.rs::sandbox_tests::a_sandbox_query_with_no_live_invoke_is_not_the_owners` (through the host) |
| R33 | `core/tests/web_security.rs::a_page_opens_at_most_five_buffers_by_command_click_in_ten_seconds` (the bound) |
| R34 | `webview/src/lib.rs::user_agent_tests::the_user_agent_follows_the_systems_safari` |
| R39 | `core/tests/web_security.rs::page_info_says_the_webkit_version` |
| R40 | `core/tests/web_security.rs::private_pages_are_locked_down_unless_the_owner_says_not` (the setting; the view's preference is windowed and untested) |

The rest are untested: R2, R3, R4, R5, R9, R10, R16, R20, R32, R35,
R36, R37, R38, and the rest of R1 (known hosts, fullscreen, Lockdown Mode). R17's
refusal of a queued question whose page no window shows any more is unchecked
(`a_page_asks_only_from_the_selected_window` checks the wait and the ask only).

R41 to R47, added by the fourth hardening pass (2026-11-22), are untested. The ones a
headless test can check: R41 (a media question, a commit, then the window selected), R42
(a `confirm` waiting, `other-window` by a key, then `y RET` typed at once), R43 (a page
navigating to a local host twice), R44 (`run-command` of `web-reader` and
`web-yank-text` for a guarded principal; the reader of a private page in the history and
the session), R45 (33 downloads of one page, then one of another). R46 and R47 need the
windowed tests.

Ninth pass (2026-11-24), resolved: R52 by
`tests/integration/tests/boundary.rs::a_remote_eval_past_its_budget_is_still_remote_controls`,
`tests/integration/tests/boundary.rs::a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package` (the reads
that depend on the principal, through the real runtime), R53 by
`core/tests/history.rs::a_page_deleted_after_its_history_was_set_aside_stays_deleted`. As
found: R52's test must send a `query` through
`LispHost` from remote control's `eval` (a `remote-control-eval` invoke whose code claims
`remote-control`) and from a guarded package's timer in the owner's runtime, for a page of
`default` and of `private` (D42). R53's: a history set aside, a page deleted, then
`history-restore-backup` (D43). The tests of R29, R44 and R50 do not cross the host or the
socket (D45); those of R4, R7, R8, R17, R21, R33, R41, R42, R45 and R46 do not cross the
web host (D44).

Eighth pass (2026-11-24): R50 and R51 were untested (D38, D39; tested in round 8). R46 has no test of a
secret field in a frame or a shadow tree (D36).

2026-11-24, R46 (the editor's side; the page script's flag and the system call unchecked):

| R46 | `core/tests/web.rs::a_focused_secret_field_of_the_page_with_the_keyboard_wants_secure_input` |

Round 5 (2026-11-22):

| Rule | Test |
|---|---|
| R41 | `core/tests/web_ask.rs::a_waiting_question_of_a_page_that_has_gone_is_refused` |
| R42 | `core/tests/web_ask.rs::keys_typed_on_after_selecting_a_pages_window_do_not_answer_its_question` |
| R44 | `core/tests/web_security.rs::a_reader_is_its_pages_and_copying_a_page_needs_its_grant` (inside the core: D45) |
| R45 | `core/tests/web_security.rs::a_page_downloading_in_a_loop_leaves_room_for_another_pages_download` |
| R28 | `core/tests/web_security.rs::a_private_pages_download_leaves_no_name_in_messages` |
| R55 | `core/tests/web_security.rs::a_page_grant_is_checked_against_the_committed_site_not_the_scripts_report` (seen failing first) |
| R56 | `core/tests/web_security.rs::a_page_read_after_a_navigation_waits_for_the_new_document` (seen failing first: read "Secret" as the new site's) |
| R57 | `core/tests/web_security.rs::a_page_grant_names_its_scheme_and_port` (seen failing first: `example.org` covered `http://example.org/`) |

Twelfth pass (2026-11-28):

| Rule | Test |
|---|---|
| R58 | `core/tests/web_security.rs::a_page_cannot_start_hints_by_saying_a_hint_moved` (seen failing first: `a page started hints by itself`) |
| R60 | `core/tests/web_extensions.rs::an_extensions_tab_does_not_reach_the_owners_network` (seen failing first: `Open http://192.168.1.1/reboot`, then the blank tab's navigation allowed), `core/tests/web_security.rs::a_blob_document_of_a_public_page_does_not_reach_the_network_unasked` (seen failing first), `core/src/web/extensions.rs::tests::a_pattern_names_a_host_only_without_a_wildcard` |
| R62 | `core/tests/web_security.rs::a_page_cannot_take_the_name_of_an_edom_buffer_not_made_yet` (seen failing first: `find_buffer("*grants*")` was the page) |
| R63 | `core/tests/web_security.rs::a_page_cannot_fill_the_kill_ring_or_start_marks_unasked` (seen failing first: `an unasked selection reached the kill ring`; the refusal to remote control was added with the fix and not seen failing) |
| R64 | `core/tests/web_extensions.rs::an_extensions_name_cannot_hide_what_it_asks_for` (seen failing first: the name's own `(signed by team ...)` and a U+202E in the question, the real signer 360 characters in) |
| R65 | `core/tests/web_security.rs::a_downloads_name_cannot_say_where_it_comes_from` (seen failing first: `Save statement.pdf from bank.example (verified)    ... .pdf from evil.example to: `) |
| R66 | `core/tests/web_security.rs::a_public_pages_link_opened_in_a_new_buffer_asks_before_the_network` (seen failing first: `Command-click reached the network unasked`) |
| R67 | `core/tests/web_security.rs::going_back_lends_the_owners_load_only_to_the_entry_gone_to` (seen failing first) |
| R68 | `core/tests/system_open.rs::a_link_from_another_application_is_shown_without_its_user_name` (seen failing first: `Opened https://www.bank.example:secure-login@evil.example/x for another application`) |
| R69 | `shell/tests/web.rs::a_page_cannot_flood_the_mirror_with_events_of_its_own` (windowed, invisible; seen failing first: 40,234 bytes sent for 40 dispatched `pageshow`s after 963, and with the focus check alone taken out, 202 messages for 200 `focusin`s). The visibility half is untested: a click in a window that is never key focuses nothing, and the one test that makes the window key is `just test-web-keys`'s |
| R18, R70 | `core/tests/web_security.rs::a_frame_with_no_origin_is_named_by_its_page_and_gets_no_permission` (seen failing first: the motion question was asked of `://`) |
| R71 | `webview/src/mac.rs::quarantine_tests::a_download_waits_where_only_the_owner_reads_it` (seen failing first: the directory was `0755`) |
| R72 | `core/tests/web_security.rs::a_private_download_copied_to_another_volume_leaves_no_name_in_messages` (seen failing first: `Downloaded ~/Downloads/clinic-results.pdf` in `*Messages*`), `core/tests/web_security.rs::a_private_pages_failed_pdf_leaves_no_address_in_messages` (`Editor::web_pdf_download_failed`, added with the fix; the shell's call is not crossed) |
| R73 | `shell/src/panics.rs::tests::a_panics_record_says_no_address` (seen failing first with the filter taken out of `record_text`; the record was written with `{info}` as it was) |
| R74 | `shell/tests/web.rs::a_page_cannot_hide_its_focused_secret_field_by_naming_a_form` (windowed, invisible; seen failing first: `(focus ... 0 0 0)` with the password field focused, and `(focus ... 1 0 0)` for a masked `contenteditable`) |
| R61 | `core/tests/web_security.rs::a_page_cannot_make_its_upgraded_navigation_the_owners` (seen failing first: `Open https://bank.example/transfer?to=evil` from a page with no snapshot); `core/tests/web_bar.rs::a_link_to_http_is_loaded_over_https_first_and_asks_before_http` (told, fallback included) |
| R59 | `core/tests/web_security.rs::a_pages_script_cannot_move_the_bar_to_another_site` (seen failing first: the bar showed `https://bank.example/login` for `evil.example`'s document) |
| R66 (PDF links) | `core/tests/pdf.rs::a_pdfs_link_to_the_local_network_is_asked_about` (seen failing first: `opened with no question`) |
| R99 | `webview/src/sitedata.rs::tests::a_file_swapped_or_linked_in_after_the_listing_is_not_sealed` (seen failing first: the hard-linked file was sealed and restored; the swap for a link and for another file through `open_listed`, added with the fix; a directory swapped for a link unchecked) |

Thirteenth pass, fixes (2026-11-28, SEC-0177). Every test below was run against main's
sources (the tests kept, the fix taken out) and failed there first, with the message
quoted:

| Rule | Test |
|---|---|
| R75 | `core/tests/web_security.rs::a_redirect_to_http_is_neither_the_shown_pages_navigation_nor_the_owners` (seen failing first: `Tell ["replace","7500-1","https://forum.example/account/delete?confirm=1"]` to the document shown), `::a_document_with_no_snapshot_keeps_no_navigation_waiting_for_ever` (seen failing first: no word after 5 s, the navigation waited for ever) |
| R76 | `core/tests/web.rs::a_text_field_the_user_focused_gets_the_keyboard_and_loses_it_with_the_focus` (seen failing first: the page's own blur took the keyboard back); `shell/tests/web.rs::a_page_that_blurs_its_field_gets_no_paste_and_no_commands` (windowed, invisible; seen failing first: `expect state insert`, the state was normal; and with main's page script, `p` pasted `hellohttp://127.0.0.1:.../form.html` into the field the page blurred; the field the page focused itself, a third case, was added with the fix) |
| R77 | `shell/tests/web.rs::a_field_the_owner_cannot_see_takes_no_keys` (windowed, invisible, through `g i`'s request, since a click needs a key window; seen failing first: a field at opacity 0.05 took the keys, `state insert`). `Typing into <host>'s field` is not checked by a test |
| R78 | `shell/tests/web.rs::a_page_sets_the_pace_of_none_of_the_scripts_messages` (windowed, invisible; seen failing first: 600 focus changes made 1200 messages), `core/tests/web_security.rs::a_page_renames_its_buffer_a_few_times_a_second_at_most` (seen failing first: `Title 49`), `core/src/web.rs::tests::a_poll_applies_a_bounded_number_of_messages` (seen failing first: one poll applied all 768) |
| R79 | `core/tests/web_security.rs::a_download_is_from_the_page_that_started_it` (seen failing first: `From bank.example, save statement.dmg to:`; on main the test was built without the new `WebDownload::page`). The host's half (`Download::started_on`) is not crossed by a test |
| R80, R81 | `core/tests/web_security.rs::the_yes_to_the_network_question_is_the_pages_navigation_of_one_origin` (seen failing first: `Open http://192.168.1.1/apply.cgi?dns=evil`) |
| R82 | `core/tests/web_security.rs::a_blank_document_cannot_say_it_is_the_router` (seen failing first: the bar showed `http://192.168.1.1/`) |
| R83 | `core/tests/pdf.rs::a_pdfs_file_link_never_names_a_host` (seen failing first: the link was opened as a remote name) |
| R84 | `core/tests/web_ask.rs::a_folder_upload_says_it_is_one_and_never_sends_the_home_directory` (seen failing first: `bank.example wants a file to upload: `) |
| R85 | `core/tests/web_extensions.rs::an_extension_signed_by_another_team_is_another_extension` (seen failing first: the question named only the new team) |
| R87 | `core/tests/web_extensions.rs::an_extensions_question_puts_every_site_first` (seen failing first: `access to *://a1.example/*, ... and 2 more` for `<all_urls>`, and `webRequest` left to `and 1 more`) |
| R88 | `core/tests/web_extensions.rs::a_message_that_names_an_extension_shows_its_name_cut` (seen failing first: the changed team 300 spaces in). The popup chooser's identifiers are not checked by a test |
| R89 | `core/tests/web_extensions.rs::a_planted_plain_extensions_file_is_not_taken` (seen failing first: `a planted plain extensions file was taken`, with a seal that opens as the host's vault does) |
| R90 | `core/tests/web_security.rs::every_address_edom_says_is_shown_without_its_user_name` (seen failing first: `https://www.bank.example:secure@evil.example/x did not load: offline`) |
| R92 | `core/tests/editor.rs::a_question_waits_for_the_owner_to_stop_typing` (seen failing first: the input was `ess`) |
| R93 | `core/tests/web_security.rs::a_page_opens_at_most_five_windows_in_ten_seconds` (seen failing first: a sixth window opened) |
| R96 | `core/tests/web_security.rs::a_window_shows_no_address_before_its_document` (seen failing first: `https://me:pw@bank.example/login` shown before any commit) |
| R97 | `webview/src/pdf.rs::tests::a_capture_takes_only_the_main_frames_pdf` (seen failing first: a frame's PDF was `Download`) |
| R98 | `core/tests/web_ask.rs::an_open_question_goes_with_its_document` (seen failing first: the camera question stayed open over another site) |

Fourteenth round, fixes (2026-11-28, SEC-0178). Each test was run against the sources
before its fix and failed there first, with the message quoted:

| Rule | Test |
|---|---|
| R86 | `shell/tests/web.rs::an_extensions_tab_update_goes_where_its_own_tabs_may` (windowed, invisible, the test extension's `tabs.update`; seen failing first: `Loaded http://localhost:<port>/two.html?from-update`, the tab showing a page of 127.0.0.1); `core/tests/web_extensions.rs::an_extensions_tab_update_is_checked_as_its_new_tabs_are` (another scheme, another extension's page, an ungranted local host; written with the fix, as `TabAction::Load` is new) |
| R90 | `core/tests/web_security.rs::the_fallback_refusal_and_copied_show_no_user_name` (seen failing first: `https://www.bank.example:secure@evil.example/x did not load (The certificate is not valid.); not loading it over http ...`; `Copied <url>` with its user name, the second half). The terminal's `Following`, `Not a web address` and `Forgot` are not checked by a test |
| R91 | `engine/tests/browse.rs::a_drawn_pages_link_to_the_owners_network_is_asked_about` (seen failing first: `Following http://192.168.1.1/apply.cgi?dns=evil`, unasked). The reader takes the same path (`follow_link`); it is not crossed by a test of its own |
| R94 | `core/tests/web_security.rs::a_private_fetch_stays_private_after_its_page_is_gone` (seen failing first: `The PDF https://clinic.example/r.pdf could not be downloaded` in `*Messages*`) |
| R95 | `shell/src/panics.rs::tests::a_panics_record_keeps_no_text_of_a_title_it_quoted` (seen failing first: the record kept `my bank password is hunter2` after the title's own backquote) |
| R101 | `core/tests/web_bar.rs::a_link_to_http_is_loaded_over_https_first_and_asks_before_http`, `a_typed_http_url_asks_before_plain_http_and_the_yes_lasts_the_run` (seen failing first: no question); `core/tests/web_security.rs::the_fallback_refusal_and_copied_show_no_user_name` (the question names the host alone), `a_link_opened_in_a_buffer_of_its_own_is_the_pages_window` (the owner's link); Lisp cannot answer it: `a_typed_http_url_asks_before_plain_http_and_the_yes_lasts_the_run`; a page's or a package's answer unchecked |
| R102 | `core/tests/web_security.rs::pages_may_fill_the_screen_unless_the_owner_says_not`, `shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows` (the preference, read back), `shell/tests/web.rs::real_fullscreen_page_fills_the_screen_and_comes_back` (shows a window: `just test-web-fullscreen`); the label itself is looked at by a person |
| R103 | `core/tests/web_security.rs::the_owner_opens_a_page_in_another_browser`, `core/tests/web_security.rs::an_apple_sign_in_is_begun_again_in_the_other_browser` |
| R100 | `shell/tests/web.rs::a_link_opened_in_a_buffer_of_its_own_is_the_pages_navigation` (windowed, invisible, a local server reporting the request; seen failing first: `site none cookies [lax=1; strict=1] referer none` for both the Command-click and `F`); `core/tests/web_security.rs::a_link_opened_in_a_buffer_of_its_own_is_the_pages_window` (seen failing first: `Open { url: "https://bank.example/transfer?to=me" }`; the `https:` first and its failure, R93's count and the window's `y` with it); `core/tests/web.rs::capital_f_opens_a_link_in_a_new_buffer_and_the_page_stays`, `::command_click_opens_a_link_in_a_new_buffer`, `core/tests/web_security.rs::a_public_pages_link_opened_in_a_new_buffer_asks_before_the_network` (changed with the fix) |

The windowed Command-click is the view's own `mouseDown:` and `mouseUp:` with Command held,
the click noted as the event monitor notes a real one (`WebViews::post_click`): a window
that is never shown is never key, and WebKit follows no posted click in it. The monitor's
own half of R33 is not crossed by a test.

## 10. Divergences

- **D1 (R1).** Resolved (2026-11-24): `configure` sets `upgradeKnownHostsToHTTPS` and
  element fullscreen off itself, and `WebViews::settings` reads them back with Lockdown
  Mode, the store's persistence and cookie policy and the user agent's application name;
  the windowed test `third_party_cookies_and_storage_are_what_webkit_allows` reads every
  one in `default` and `private` (`print protections`).
  As found: three settings were read back, and the other three were WebKit's defaults,
  neither set nor read. R1's "Lockdown Mode as the system has it" now holds for `default`
  only (R40).
- **D2 (R3).** Safe Browsing in an application's view is unverified (WV-0031): the
  preference is set and read back on in every view (D1), but whether WebKit consults the
  lists for an application cannot be checked without a known bad page on the network,
  which no test of edom reaches. WebKit's warning is a view of its own over the page; what
  edom's bar, mirror and keys do while it shows is unknown.
- **D3 (R4).** Resolved (WV-0068): both handlers drop a message whose `frameInfo` is not
  the main frame or whose `world` is not edom's (`from_edoms_script`), counting it in
  `MessageCost::refused`. No test posts from another frame or world (a windowed test
  would need an extension's world). As found: the handler checked only that the body was
  a string.
- **D4 (R6).** Resolved: `secretField` also takes a field whose computed
  `-webkit-text-security` is not `none` as secret, and keeps it so
  (`core/src/web/edom.js`, `masked`), checked by
  `shell/tests/web.rs::secrets_in_forms_stay_in_the_page` (windowed). As found: it read
  `type` and `autocomplete` only.
- **D5 (R7).** Resolved for what the core asks by itself (WV-0068): `resync`,
  `clearHints` and R8's redraw go through `WebCommand::Tell`, tested by
  `core/tests/web_security.rs::the_core_gives_a_page_no_activation_of_its_own_accord`.
  Open: a command a guarded package runs (`web-scroll-down` through `run-command`) is
  still an `Eval`, so a package's command gives the page activation as the owner's key
  does; and whether `evaluateJavaScript`'s activation reaches the page's world is still
  unverified. As found: the core asked `resync()` with `Eval` when a patch did not fit
  or the queue was full.
- **D6 (R8).** Resolved (WV-0069), tested by
  `core/tests/web_security.rs::a_hint_whose_element_moved_activates_nothing` (the core's
  part) and `shell/tests/web.rs::hints_links_and_find_work_on_a_page_that_changes`
  (labels drawn and followed in WebKit). Still so: the page's own `MutationObserver` sees
  the host arrive (R9), and a page can draw its own top-layer element over the labels
  after they are shown; the activation check stands behind both. As found: the overlay
  was a `div` with inline styles that were not important, and `activate` clicked
  whatever element the id named, wherever it was.
- **D7 (R11).** Partly resolved: a host of more than 64 characters loses its subdomain
  from the left with `…` (`engine/src/bar.rs::fit_subdomain`), tested by
  `engine/src/bar.rs::tests::a_long_host_keeps_its_registrable_domain`. Open: a host of 64
  or fewer characters in a window too narrow for it is still not cut by the window's
  width (`engine/src/view/fit.rs` counts the host as never giving way; how `ui.css` clips
  it is unverified), and the registrable domain is a heuristic (`split_host`):
  `evil.github.io` shows `github.io` in bold.
- **D8 (R12).** Resolved: buffer names, `Loaded`, `Opened in a new buffer`, `A window
  of` and `Following` use `edom_core::shown_url` (no user name or password, the host in
  ASCII), and `web-page-info` adds `(the address carries a user name)`; tested by
  `core/tests/web_security.rs::userinfo_is_never_shown_as_part_of_an_address`. Open: the
  URL prompt's candidates come from the history, which keeps no userinfo
  (`history_url`), unchecked by a test here. As found: a committed page's buffer was
  named after its whole URL, userinfo included.
- **D9 (R13).** Resolved: `Editor::page_shown_url` gives a `blob:` document's inner
  origin and an opened `about:` document's opener's page, which the bar shows and
  `page_security` judges; tested by
  `core/tests/web_security.rs::a_blob_page_shows_the_origin_it_belongs_to`. An opened
  `about:` document shows the opener's host and its own address where the path goes. As
  found: `page_security` was `Local` for `blob:` and `about:`, and a `blob:` page showed no
  host and no indicator.
- **D10 (R14).** Resolved: `PageSecurity::Pinned`, drawn as `pinned` in the warning's
  place with no padlock, and `web-page-info` says `secure: certificate pinned by you for
  <host>`; tested by
  `core/tests/web_security.rs::a_pinned_certificate_is_not_shown_as_a_trusted_one`. A
  local host that has a pin is shown pinned even if WebKit would also trust its
  certificate. As found: a pinned certificate's page got the padlock.
- **D11 (R15).** Resolved (`Editor::web_rename`), tested by
  `core/tests/web_security.rs::a_pages_title_does_not_name_it_like_another_buffer`. Open:
  a buffer made after the page with the page's name (a file `init.rkt` opened after a
  page titled `init.rkt`) is not renamed, and the page's buffer is marked as a page only
  by its major mode and the bar. As found: a title or URL renamed the buffer as it was.
- **D12 (R17).** Resolved (SEC-0145), tested by
  `core/tests/web_security.rs::a_page_asks_only_from_the_selected_window`. As found: a
  question was refused only when no window showed its page; a page shown in another
  window asked at once, and after SEC-0120's 500 ms the keys the owner typed (a
  terminal's password, say) went into the page's `prompt()` and were sent with `RET`.
- **D13 (R18).** `origin_string` writes `scheme://host` as WebKit gives them
  (`webview/src/mac.rs:992-1006`); what WebKit gives for an opaque origin is unverified.
- **D14 (R19).** Resolved (SEC-0144), tested by
  `core/tests/web_security.rs::https_first_upgrades_a_pages_navigation_as_the_pages_own`.
  What headers WebKit sends for the script's `location.replace` is WebKit's; no test
  reads them at a server. As found: the upgrade refused the page's navigation and loaded
  the `https:` URL with `WebCommand::Open`, `loadRequest` of a fresh `GET`, which WebKit
  sends as the owner's (`Sec-Fetch-Site: none`, `SameSite=Strict` cookies sent), without
  the form's body or the page's referrer.
- **D15 (R21).** Resolved (SEC-0143, `core/src/web/nav.rs`), tested by
  `core/tests/web_security.rs::a_public_page_reaches_a_local_host_only_with_the_owners_yes`.
  As found: the policy asked the network choke point about the URL alone; the host does
  not report who started a navigation; the guard never blocks a top-level document
  (`webview/src/guard.rs:9-12`, SEC-0070).
- **D16 (R22).** Resolved (WV-0067): the response policy is
  `webview::pdf::response_choice`, which never sends a main frame's PDF to edom's view;
  `web-pdf-open` asks the host (`WebCommand::OpenPdf`, `WebViews::open_pdf`). Tested by
  `core/tests/pdf.rs::a_pages_pdf_opens_in_edoms_view_only_when_the_owner_asks` and
  `webview/src/pdf.rs::tests::a_pages_pdf_is_shown_by_webkit_unless_captured`. As found:
  a main frame's PDF was downloaded for edom's PDF view whenever a PDF directory was set,
  whoever started the navigation, and PDFKit parsed it in edom's process (SEC-0099).
- **D17 (R23).** Resolved, tested by
  `webview/src/mac.rs::quarantine_tests::a_download_is_quarantined` and
  `::a_download_says_where_it_came_from` (no window). As found: the attribute was
  `0081;<time>;edom;` with no UUID and no where-froms.
- **D18 (R24).** Resolved (SEC-0147), tested by
  `core/tests/web_security.rs::every_download_asks_where_to_save_it`. Still so: a
  download starts without a question (the host decides at the response, which cannot
  wait), so its bytes reach the temporary directory before the owner answers
  (`spec/web/browser` D10 for the missing size bound). As found: a download was kept in
  the downloads directory without a question.
- **D19 (R25).** Resolved (2026-11-24): the cookie policy of every store is read back
  (`allow`, WebKit's default; there is no public third-party setting, and edom uses no
  private one), and `shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows`
  establishes what another site's frame keeps in `default` and `private` in memory and
  in `default` on disk: third-party cookies blocked both ways, storage partitioned,
  `hasStorageAccess()` false (§7, Tracking). It runs on the system's WebKit, so a WebKit
  that changes this fails it.
- **D20 (R26).** Resolved in part (2026-11-24): a jar's cookie still has no partition,
  but a cookie whose properties name one is not written to the jar
  (`names_a_partition`). Whether WebKit's cookie store reports a partition in
  `NSHTTPCookie.properties` (under a private key) is unverified; the windowed test checks
  that no cookie a frame set reaches its site's own pages.
- **D21 (R27).** Resolved, tested by
  `core/tests/web_security.rs::the_https_hosts_are_no_visit_log_and_go_with_the_history`.
  Open: `clear-history` with a number of days forgets no host (the digests carry no
  time). As found: the HTTPS hosts were only ever added to, in a file of plain names.
- **D22 (R28).** `spec/web/browser` D34 (`*Messages*`) and `spec/web/pdf` R107 (a
  private PDF's text in the session file) are still open.
- **D23 (R29).** Reopened by the fourth pass (2026-11-22): the queries are refused, but a
  page's text reaches a guarded principal by other ways (D33, R44). Resolved for queries
  (SEC-0146), tested by
  `core/tests/web_security.rs::a_guarded_package_reads_a_page_only_with_a_grant_for_its_site`.
  Still open: the buffer list (`buffers`) names pages by their URL or title, and a page's
  buffer name is read by queries that read no text; R12 and R15 bound what it says. As
  found: a guarded package read every page's text and fields.
- **D24 (R33).** Resolved: the host's click monitor records a left mouse-down with
  Command per view, and the policy takes a link as one for a new buffer only within 1 s
  of one (`command_clicks`); `web_link_in_new_buffer` opens at most 5 buffers per page in
  10 s, then says `<host> opened too many buffers at once: not opened`. The bound is
  tested by
  `core/tests/web_security.rs::a_page_opens_at_most_five_buffers_by_command_click_in_ten_seconds`;
  the host's check is not (it needs a script's click with `metaKey` in a window). As
  found: `new_buffer` was taken from the action's type and modifier flags alone, and
  nothing was bounded.
- **D25 (R34).** Resolved: the application name is `Version/<Safari's
  CFBundleShortVersionString> Safari/605.1.15`, read once from `/Applications/Safari.app`
  (`edom_webview::user_agent_application`), tested by
  `webview/src/lib.rs::user_agent_tests::the_user_agent_follows_the_systems_safari`. As
  found: fixed at `Version/18.0 Safari/605.1.15`.
- **D26 (R35).** `getDisplayMedia` is unverified.
- **D27 (R36).** Extension controllers are made from a configuration with no rule list
  (`webview/src/mac.rs:5494-5500`), and an extension's own page from its context's
  configuration (`webview/src/mac.rs:5620-5626`); whether WebKit lets a host give an
  extension's background content a rule list is unverified.
- **D28 (R37).** WV-0036, not done: an update starts with the old grants.
- **D29 (R39).** Resolved: the shell gives the core WebKit's bundle version
  (`edom_webview::webkit_version`, `CFBundleVersion` of `com.apple.WebKit`) and
  `web-page-info` ends with `WebKit <version>`; tested by
  `core/tests/web_security.rs::page_info_says_the_webkit_version`. As found: it said the
  URL and the certificate only.
- **D30 (R41).** Resolved (round 5, 2026-11-22): a question keeps its page's document (the page's serial when it asked) and one whose document has gone is refused with R41's message. As found: A queued question is tied to its buffer only: `web_ask_next`
  (`core/src/web/ask.rs:469-510`) checks that the buffer is a page and a window shows it,
  not that the document that asked is still there. A camera question of `a.example` that
  waits while the page goes to `b.example` is asked over `b.example`'s page (naming
  `a.example`), and `always` grants `a.example`. What WebKit does with the answer to a
  request of a document that is gone is unverified.
- **D31 (R42).** Resolved (round 5, 2026-11-22): a question asked after a command selected its window, by `web_ask_waiting` (a click) or by a frame given the keyboard (`focus_frame` now asks it), opens as a prompt the owner's key did not open, so keys typed within the question delay are ignored; one asked after the owner answered the one before keeps its unguarded prompt. As found: A waiting question opens unguarded after the owner's key. `web_ask_next`
  runs from `minibuffer_refresh` (`core/src/minibuffer.rs:1133`) inside `handle_key`,
  while `owner_key` is on, so the prompt is made with `guarded: owner_only ||
  !self.owner_key` (`core/src/minibuffer.rs:903`) false for `alert`, `confirm` and
  `prompt`: after the key that selects the page's window (`C-x o`, `M-l`), the next keys
  typed go into the page's question, and a `prompt()`'s text is sent with `RET`. Owner-only
  questions keep their delay. A frame given the keyboard (`focus_frame`,
  `core/src/frame.rs:260-281`, from `shell/src/app.rs:2033`) asks nothing until the next
  command.
- **D32 (R43).** `web_ask_local` (`core/src/web/nav.rs:151-195`) opens its prompt at once,
  whatever window shows the page or whether any does, outside R17's queue and R108's
  bounds; a refused navigation asks again the next time. A background page that sets
  `location` to a local address on a timer opens the question again each time the owner
  answers it, and while it is open every other page's question and download waits. The
  prompt is owner-only, so typed keys do not answer it.
- **D33 (R44).** Resolved (round 5, 2026-11-22): the reader is made in the page's profile before its document is shown (so no history or session entry for a private page) and is read as the page (`WebPages::readers`, `reading_page_of`); `web-reader`, `web-yank-text`, `web-copy-url` and `web-copy` refuse a principal that may not read the page (`web_refuse_copying`). A guarded package runs none of them (principals R19); remote control granted them is refused. Visual state's `y` and PDFs made from pages (pdf R120) are not changed. As found: What is made from a page is not the page's. `web_open_reader`
  (`core/src/web.rs:2523-2539`) shows the article with `show_page(None, ...)`: a rendered
  page buffer of profile `default` that is not a web page (`is_web_page` false). So the
  reader of a `private` page records its URL and title in the history file
  (`history_records`, `core/src/history/mod.rs:513`), is written to the session file and
  comes back at the next start loaded in a `default` view (`saved_content`,
  `core/src/session.rs:1021-1037`), and its text is read by any principal, grant or not
  (`reading_page_of`, `core/src/web/reading.rs:37-42`, knows web pages and field-edit
  buffers only). A guarded package can make one itself: `web-reader` (`web.rs:3366`),
  `web-yank-text` (`web.rs:3867`) and `web-copy-url` (`web.rs:3850`) check no principal,
  so `run-command` of one in a page's buffer (its id from `buffers`) puts the page's text in
  a buffer or the kill ring it can read. PDF buffers: `spec/web/pdf` R120.
- **D34 (R45).** Resolved (round 5, 2026-11-22): a page has at most 3 downloads waiting (`UNPLACED_PER_PAGE`), the one asked about included. As found: `UNPLACED_MAX` (32, `core/src/web/download.rs:98`) is one count for every
  page, and downloads have no rate bound (`spec/web/browser` D10): one page that navigates
  to attachments fills it, and a later download of another page is removed unasked.
- **D35 (R24, R28).** Resolved (round 5, 2026-11-22): `Unplaced` keeps whether its page was private, and the question's answer, a question left and the queue's refusal say what they say under `privately_if`. As found: A private page's download says its name in `*Messages*`: the
  question's answer (`core/src/web/download.rs:280-312`) and `web_keep_download_in`'s
  messages (`:364-415`, `Downloaded <path>`, `<name> was not kept`) run after the event,
  outside `for_page`, and `Unplaced` (`:78`) keeps no profile to run them under.
- **D36 (R46).** Narrowed (2026-11-24, SHELL-0006): the page's script adds a fourth field
  to its `focus` message, whether the focused field is a secret's by R6's test
  (`secretField`: `type=password`, once one, masked with `-webkit-text-security`, or an
  `autocomplete` naming a secret), and the shell turns secure event input on while the
  page with the keyboard (`web_keys_owner`) has such a field focused
  (`Editor::web_secret_field_has_keys`). What remains: a field that becomes masked while it
  has the focus is seen only at the next focus change; the script's side and the system
  call are not checked by a test; with `KeyTarget::HostKeepingFocus` the keys are edom's,
  not the field's, so nothing secret is typed there, and whether WebKit's own secure input
  for a `type=password` field is held then is still unverified. Eighth pass: the page's
  script runs in the main frame only (`forMainFrameOnly: true`,
  `webview/src/mac.rs:1222-1228`) and reads `document.activeElement`
  (`core/src/web/edom.js:591`), which stops at a frame or a shadow root: a password field
  in a frame (an embedded sign-in, a payment form's card fields) or inside a web
  component's shadow tree is not seen as a secret's, and its keys are typed with secure
  input off (medium: what a program watching keyboard events may read). As found:
  `secure_input_wanted` looked only at the minibuffer.
- **D37 (R47).** Unverified: `shell/src/keys.rs:4` says IME and dead keys are not handled
  in edom's windows; what a page's field gets is not established.

### Eighth pass (2026-11-24)

Checked against the code: R48's order holds (`history_read_file`,
`core/src/history/mod.rs:652-768`): the plain file is copied to `history.plain.bak`
before anything encrypted is written, a copy that cannot be made leaves the file as it is,
the copy is removed only after an encrypted file was read back (`:731-738`), an encrypted
file that does not open is renamed aside under a free name (`history_move_aside`,
`:773-794`), and edits made while the key was awaited are done again over the file's
pages (`history_read_after_wait`). Each write is atomic and flushed before the Keychain's
generation is raised (`write_file`; `FileAccess::write_atomic_at`, `core/src/fs.rs`). A
run killed at any point loses at most the visits since the last write. R49 holds:
`s` keeps no pattern (`web_extension_granted`, `core/src/web/extensions.rs:1323-1374`),
WebKit then asks through the delegate and the owner is asked, and an older extensions
file keeps the patterns it granted. D1, D19, D20 and D36's narrowing were checked: the
windowed test reads every field D1 names in both stores.

- **D38 (R50; eighth pass; medium, privacy). `clear-history` leaves the plain copy, and
  `history-restore-backup` brings cleared pages back.** Resolved (round 8, 2026-11-24,
  SEC-0165): clearing every page removes `history.plain.bak` and the histories set aside;
  clearing by days and `history-delete` drop those pages from the copy (removing a copy
  left empty or that cannot be written again); `history-restore-backup` is owner-only
  (principals R56). As found: `history_clear`
  (`core/src/history/mod.rs:1110-1131`) empties the pages and forgets the HTTPS hosts but
  leaves `history.plain.bak`, which holds every page visited before the history was
  encrypted, in plain text, until a later run reads the encrypted file back (and for good
  while no run has the key). `history_restore_backup` (`:798-843`) merges every page of
  the copy into the history, whatever was cleared or deleted since; the command is
  `Effect::Local` (`:1190-1191`) with no owner check. Found by reading.
- **D39 (R51; eighth pass; medium, the history lost though its file is there). An older
  history moved aside is never read again.** Resolved (round 8, 2026-11-24, SEC-0165):
  every history set aside is offered when it is (`M-x history-restore-backup takes its
  pages back if it opens with this run's key`), and `history-restore-backup` merges the
  pages of each `history.unopened[.N]` that opens with the run's key, an older copy
  included (`FileSeal::decrypt_older`, `Vault::decrypt_older_file`), leaving the files as
  they are. Telling an older copy from a newer format by the message's words stays. As
  found: `Vault::decrypt_file`
  (`webview/src/jar.rs`, the generation check after opening) refuses a file older than
  the newest generation the Keychain holds, and `history_read_file` moves it to
  `history.unopened` and begins an empty history (`core/src/history/mod.rs:684-712`).
  Nothing in edom reads a `history.unopened` file: `history-restore-backup` reads only the
  plain copy, which is gone once an encrypted file was read back. A backup of the edom
  directory put back (Time Machine, a new Mac), or a power loss after the generation
  reached the Keychain but before the rename reached the disk (`sync_dir`'s failure is
  ignored, `core/src/fs.rs:757`), leaves the whole history in a file edom will not open,
  though the key that sealed it is the run's. Whether an error is an older copy or a newer
  format is told by the words of the message (`unopened: !why.contains("newer")`,
  `core/src/history/mod.rs:290`). Found by reading.
- **D40 (R49; eighth pass; low). An extension can be allowed a site it does not ask
  for.** `web-extension-allow-site` offers every enabled extension
  (`web_extension_choices(Some(true))`, `core/src/web/extensions.rs:1836`), not those
  whose manifest asks for the page's site, and `y` grants `SCHEME://HOST/*` whatever the
  manifest asks for (`web_extension_allow_sites`, `:1378-1400`). What WebKit does with a
  granted pattern no manifest pattern covers (content scripts are not injected; host
  access through `scripting` or `tabs` may be) is not established. Found by reading.

- **D41 (R29; eighth pass; high). A guarded package reads pages with no grant through its
  buffer reads.** Resolved (round 8, 2026-11-24) with principals D23: the sandbox's
  queries that name no live invoke are answered for `(unknown)`, and the buffer backend
  names its invoke. As found: R29 holds only for a query that names a live invoke. The host answers a
  `query` that names none as the owner, without the sandbox's floor every other request
  gets (`lisp-host/src/host.rs:2024-2026`, against `floor` at `:433-438`), and the buffer
  backend a command's code reads through sends its queries with no invoke
  (`lisp/runtime/client.rkt:924`; only `client-query`, `:358-363`, names one). So
  `buffer-substring` in a guarded package's command reads any default-profile page, and
  `web_refuse_reading` lets it through (`core/src/web/reading.rs:73-75`). The test cited for
  R29 sets the principal inside the core and never crosses the host. The same finding from
  the principals' side is [principals D23](../security/principals.md#D23). Found by reading.

### Ninth pass (2026-11-24)

D38, D39 and D41 were checked against the code. D41 holds for the sandbox: the host
answers a sandbox `query` naming no live invoke for `(unknown)`
(`lisp-host/src/host.rs:2016-2031`), the buffer backend names its invoke
(`lisp/runtime/client.rkt:923-927`), and the cited test sends its queries through
`LispHost` with the sandbox's role. It does not hold for the owner's runtime (D42). D39
holds: `history-restore-backup` reads every `history.unopened[.N]` through
`FileSeal::decrypt_older` (`core/src/history/mod.rs:801-880`; `Vault::decrypt_older_file`,
`webview/src/jar.rs:731-776`), and the set-aside message offers it. D38 holds for the
plain copy and for clearing everything; it is reopened in part for the histories set aside
(D43).

- **D42 (R29, R52, spec/web/browser#R187; ninth pass; high, a security hole). Remote
  control's `eval`, and a guarded package's timers and hooks in the owner's runtime, read
  every page as the owner, private pages included.** The host answers a `query` for the
  principal of the live invoke it names and otherwise for the runtime's floor
  (`lisp-host/src/host.rs:2016-2031`); a `query` carries no package
  (`protocol/src/message.rs:850-858`), unlike every other request, whose principal
  `request_principal` takes from the package the runtime says runs (`:1790-1806`). Remote
  control's `eval` runs the client's code inside the invoke of `remote-control-eval`,
  which is the owner's plumbing: the host gives that invoke no principal on purpose
  (`:681-694`: `running_for_remote_control` is excepted for `REMOTE_EVAL`, and the command
  is defined by edom's own Lisp, `lisp/init/remote-control.rkt:195`), and the client's code
  says it runs as `remote-control` only through `current-package`
  (`call-as-package`, `:137`), which a query does not carry. `with-current-buffer` of a
  page in the client's code reads through the buffer backend, whose queries name the
  `eval` invoke (`lisp/runtime/client.rkt:927`), so they are answered with no acting
  principal; `running_for_remote_control` is true only while the session starts the
  invoke (`lisp-host/src/session.rs:1133-1136`), not while the host serves its queries
  later, so `web_refuse_reading` lets everything through (`core/src/web/reading.rs:68-75`).
  A remote-control client with the token reads the text, URL and title of every open page,
  of the `private` profile too, with no `page` grant and no question. The process path
  already corrects for this (`process_start` takes `REMOTE_CONTROL` for an `eval` invoke,
  `lisp-host/src/host.rs:2731-2740`); the query path does not. The same holds for a
  guarded package loaded in the owner's runtime (`#:load-path`, the in-process guard of
  [broker R62](../security/broker.md#R62)): its timer runs inside `timer-event-handler`'s invoke and its hook
  functions inside the owner's command's, both with no principal in the owner's runtime
  (`floor` is `None` there, `:433-438`), so their page reads, and `last-kbd-macro`, are the
  owner's. The tests of R29 and R187 set the principal inside the core
  (`with_principal`); the host test of round 8 covers only the sandbox's role. Found by
  reading.
- **D43 (R50, R53; ninth pass; medium, privacy). A page deleted after its history was set
  aside comes back.** Reopens D38 in part. `history-delete` and `clear-history` with days
  drop pages from the plain copy only (`history_backup_retain`, called at
  `core/src/history/mod.rs:1207` and `:1239`); the histories set aside
  (`history.unopened[.N]`) are removed only by clearing everything (`:1226-1231`).
  `history-restore-backup` then merges every page of each that opens
  (`:854-871`), a page the owner deleted or cleared by days since included. An older copy
  set aside (R51's case) holds the history as it was when the copy was made, so a restore
  after a deletion puts back what was deleted. Found by reading.
- **D44 (R4, R7, R8, R17, R21, R33, R41, R42, R45, R46; ninth pass; low). Tests of what a
  page may do do not cross the host.** The core's tests hand the core the events the host
  would (`Editor::web_event`, `web_question`, `WebEvent::Message`); the host's half of the
  boundary is not exercised by any headless test: the script-message filter that takes
  only the main frame of edom's script world (`from_edoms_script`,
  `webview/src/mac.rs:192-203`, R4, untested), the origin and `main_frame` WebKit's
  `WKFrameInfo` gives each question (`ask_from`, `:954-958`), and the Command-click record
  that R33's bound relies on (`decide_policy`, `:385-420`). A fault in that translation
  (a frame's message taken as the main frame's, a frame's origin given as the page's)
  passes every cited test. The windowed tests (`shell/tests/web.rs`) cross it for R1, R6,
  R22 and R24 only.
- **D45 (R29, R44, R50; ninth pass; low). Tests of who may read or restore do not cross
  the boundary an attacker uses.** R29's and R44's core tests make the principal acting
  inside the core (`with_principal`,
  `core/tests/web_security.rs::a_guarded_package_reads_a_page_only_with_a_grant_for_its_site`,
  `a_reader_is_its_pages_and_copying_a_page_needs_its_grant`); only the sandbox's query
  goes through the host (D42 is the hole that left). R50's owner-only half
  (`core/tests/principals.rs::only_the_owner_puts_back_an_earlier_copy_of_his_kept_state`)
  calls the core's `run_command_from_lisp` with a principal and sets
  `set_remote_control_serving` by hand; no test sends `run-command` through `LispHost` or a
  request through the remote-control socket.

### Decisions for the owner

All ten were settled on 2026-11-22 (the owner decided Q3, Q4 and Q5; the rest were decided
for him with his leave).

- **Q1.** HTTPS-only: on for `private`, off for `default`. `private` already never falls
  back to `http:` (`spec/web/browser#R13`), which is HTTPS-only's refusal; a question
  before falling back is not built for `default`, which keeps the fallback with its
  message. **Closed by decision 0190 (2026-11-30):** HTTPS-only in `default` too; a
  failed `https:` attempt asks before plain `http:` (R101), and `private` still never
  falls back.
- **Q2.** Unicode hosts: kept in ASCII (`xn--`) in the bar, buffer names and messages (R10).
- **Q3.** Settled by the owner: PDFs from websites open in WebKit's sandboxed viewer in
  the page; `g P` (`web-pdf-open`) opens the same PDF in edom's viewer; PDFs on disk open
  in edom's viewer (R22, WV-0067). Built.
- **Q4.** Settled by the owner: every download asks where to save it (R24, SEC-0147).
  Built.
- **Q5.** Settled by the owner: the owner's own config always reads pages through the
  mirror; any other package, guarded or fetched, needs a per-site grant ("Let PACKAGE
  read the web pages of mail.example.com?"); private pages are never readable by packages
  or remote eval (R29, SEC-0146). Built.
- **Q6.** Extensions' host access: per site, with "every site" as one answer. Built
  (R49, WV-0073): enabling offers `s`, no site until allowed, and
  `web-extension-allow-site` allows the page's site or every site.
- **Q7.** One shared store for `private` pages per run, and the owner is told so (R28).
  Built: `browse-url-in-profile`'s docstring and `web-page-info` say it.
- **Q8.** The history sealed with the cookies' key, as the jars are. Built (R48,
  SEC-0164).
- **Q9.** Passkeys later: the entitlement is applied for if edom becomes the owner's main
  browser (R35).
- **Q10.** A Lockdown setting for the private profile, on by default (R40). Built.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D42** Resolved (SEC-0166): a query names the package whose code asks and the host
  answers it for the principal `principal_of` proves; remote control's `eval` and a guarded
  package's timers and hooks read as themselves. A page read by them in a test of its own
  through the host is still to do (the tests read `last-kbd-macro`, the same path).
- **D43** Resolved: `history-delete` and `clear-history` by days rewrite each set-aside
  history that opens without the pages forgotten; one that does not open leaves
  `history.forgotten` (a time only) and `history-restore-backup` then says deleted pages may
  have come back.
- **D45** Resolved in part: R50 (`history-restore-backup`, `web-restore-site-data`) is
  refused to a guarded package through the host
  (`lisp-host/src/boundary_tests.rs::the_owners_commands_are_refused_to_a_guarded_package`).
  Still to do: R29 and R44 through the host with a page.
- **D44** Still open.

### Tenth pass (2026-11-24)

Round 9's resolutions checked against the code. D42 holds: a `query` names its package and
the host decides it with `principal_of` (`lisp-host/src/host.rs:2056-2083`, `:536-554`),
so remote control's `eval` (a `by_function` invoke, `:735`) and a guarded package's hook
in the owner's runtime read as themselves; still no test reads a page through the host
(the boundary tests read `last-kbd-macro`, the same path). D43 and D45 hold as resolved
in round 9. D44 is still open: no headless test crosses `from_edoms_script`
(`webview/src/mac.rs`), and the page channel into the core is unchanged
(`shell/src/web.rs:813-826` hands every message to `Editor::web_message`,
`core/src/web.rs:1687`, which only builds the mirror).

- **D46 (R29, R54; remote-control R124; medium, needs remote control's reads on). Remote
  control's socket reads pages with no grant, private ones included.** The `buffer` query
  of the socket (`core/src/remote_control.rs:2954-2983`) never calls `web_refuse_reading`
  (`core/src/web/reading.rs:68`), which only the Lisp `query` path calls; it hides only a
  concealed buffer. So a client with reads on reads a page's field-edit buffer (what the
  owner typed into a page's field) and whatever text a page's or reader's buffer holds, of
  the `private` profile too, with no `page` grant; and `buffers`
  (`core/src/remote_control.rs:2937-2953`) lists every buffer's name, a private page's
  title among them. The same client's `eval` is refused all of it (D42's resolution), so
  the hole is the second door, not the principal. See
  [remote-control](../platform/remote-control.md) D37. Found by reading.

### Round 10 (2026-11-25)

- **D46** Resolved: see [remote-control](../platform/remote-control.md) D37. Tested by
  R54's test.

### Eleventh pass (2026-11-26): the permission model attacked

R55 holds: only the main frame's commit counts (`webview/src/mac.rs:1222-1229`), its URL is
read in `didCommitNavigation`, and `file:`, `data:`, `blob:` and `about:` documents have no
host and are refused.

- **D47 (R56; moderate).** Page reads race the commit: `page.committed` is set to the new
  site at `Committed` (`core/src/web.rs:1600-1615`), but the old document's mirror stays in
  the tree until the new snapshot sets `current` (`:1841`), and `refuse_pages`
  (`core/src/web/reading.rs:121-131`) never looks at `current`. A package granted site B
  reads page A's text in that window after A navigates to B. Field-edit buffers of A were
  not checked.
- **D48 (R57; minor).** A `page` grant matches the host only: it covers every port of
  `localhost` and both `http` and `https`.

### Eleventh pass, fixes (2026-11-27)

- **D47** Resolved (SEC-0173): `refuse_pages` refuses every principal but the owner while
  the page's mirror is not current (a commit since its last snapshot of another document),
  "P may not read this page until its new document is shown". Field-edit buffers of the
  old document were not checked. Tested by R56's test.
- **D48** Resolved (SEC-0173): a `page` grant's target is the committed document's site
  with its scheme and port (`page_site`): the host alone for `https` on its default port,
  so grants kept before stay what they meant, else `SCHEME://HOST[:PORT]`
  (`http://localhost:8080`). The grants file reads both forms. Tested by R57's test.

### Twelfth pass (2026-11-28): edom's own browser layer attacked

What edom adds around `WKWebView` was attacked as a hostile page, frame, extension,
download and URL from outside, against the rule that a page can do nothing to the owner
that it could not in Safari.

- **D49 (R58; moderate, needs a compromised content process). A page turned on the hint
  keys in every buffer.** Resolved (SEC-0175): `(moved DOC)` is taken only as the answer
  to the hint the owner chose on that page and document (`WebPages::hint_chosen`), once,
  and draws the labels again only while that page is the current buffer. As found:
  `web_apply` (`core/src/web.rs`, `Built::Moved`) called `web_hint_moved` for any message
  of a current document, which started hints (`web_start_hints`) and turned the hint layer
  on everywhere (`set_everywhere(WEB_HINT_LAYER, true)`): the owner's next letters, typed
  into a terminal or a file, went to `web-hint-key` and a complete label was clicked on the
  page with `evaluateJavaScript`, which gives it activation (R7). edom's own script says it
  only from `activateHint`, so a page needs its content process to say it. Found by
  reading.
- **D50 (R59; low, needs a compromised content process). The script's report moved the bar
  to any site.** Resolved (SEC-0175): `Built::Meta` takes the URL only within the committed
  document's origin (`same_origin_or_opaque`, `core/src/web.rs`). As found: any URL the
  message named replaced `Page::url`, which the bar, the buffer's name and the history
  show; R55 kept grants on the committed site, but the owner saw `bank.example` over
  `evil.example`'s document. Found by reading.
- **D51 (R19, R61; high: cross-site request forgery past `SameSite=Strict`, no gesture).
  A page made its own navigation edom's load.** Resolved (SEC-0175): `web_https_first`
  (`core/src/web/bar.rs`) keeps a committed page's upgraded navigation in
  `WebPage::upgrade_waiting` until a snapshot makes the mirror current, and tells it then;
  the `http:` fallback of a page's navigation waits the same way; a new window with no
  document goes as the page made it. As found: a page-started `GET` to `http:` on any
  public host was told to the document only while the mirror was current, and otherwise
  loaded with `WebCommand::Open`, which `web_note_owner_load` marks as the owner's and WebKit
  sends with `Sec-Fetch-Site: none`, no `Referer` and `SameSite=Strict` cookies. A page
  chose that state at will: `location = "http://bank.example/transfer?..."` from an inline
  script before its first snapshot, or a `window.open` of it (a new window has no mirror).
  Safari sends the same navigation as cross-site. Reported by the twelfth pass's URL audit.
  `core/tests/web_bar.rs`'s pages now snapshot after each commit, as a page's script does;
  their upgrades are told, not opened.
- **D52 (R21, R36, R60; medium: a page or an extension reaches the owner's router and
  local services at top level, unasked).** Resolved (SEC-0175). As found, three ways past
  R21: a public page navigated its main frame to a `blob:` of its own, whose URL has no
  host for `url`, so `web_navigation_source` (`core/src/web/nav.rs`) found no source and
  `source.is_none_or(is_local)` let the blob document's `location = "http://192.168.1.1/..."`
  through; `web_extension_open_tab` (`core/src/web/extensions.rs`) checked a tab's URL
  with the owner's network check only and sent `WebCommand::Open`, marked the owner's, so
  `tabs.create({url: "http://192.168.1.1/..."})` was never asked about; and a tab opened
  blank and sent on with `tabs.update` had no source either. Safari has no such guard;
  R21 and R36 are edom's own promise. Reported by the twelfth pass's audits.
- **D53 (R15, R62; medium: a page stands in for edom's audit views).** Resolved
  (SEC-0175): `web_rename` appends the host to every name that starts with `*`. As found:
  R15 held only against a buffer that already existed. A page titled `*grants*` (or
  `*remote-control*`, `*trusted directories*`) while no such buffer was open kept that
  name; `list-grants` (`core/src/grants.rs`) and the others find their buffer with
  `find_buffer`, which returned the page, wrote their text into its leaf and switched to
  it, so the window showed the page's own drawing of "no grants" or a remote-control log
  with entries removed; `*web site data*` killed the page buffer instead. Reported by the
  twelfth pass's audit of page strings.
- **D54 (R5, R63; moderate, needs a compromised content process; and R44's gap). A page
  wrote the kill ring and started marks unasked.** Resolved (SEC-0175): `Built::Selection`
  is taken only against `WebPage::yanks_asked` and `visual_asked`, and `web-select-yank`
  calls `web_refuse_copying`. As found: `web_selection_arrived` (`core/src/web.rs`) pushed
  any `(sel DOC 1 TEXT)` onto the kill ring (up to the message bound), which reaches the
  pasteboard, and a `(sel DOC 0 ...)` started mark hints, an evaluation with activation
  (R7, as D49); `web-select-yank` alone of the commands that copy a page checked no
  principal. Reported by the twelfth pass's audit of the page script.
- **D55 (R64; low-medium, needs the author of an installed signed extension). An
  extension's name faked its signer.** Resolved (SEC-0175): `web_extension_name`
  (`core/src/web/extensions.rs`) returns the name through `shown_name`, 40 characters.
  As found: the manifest's name went into the enabling question raw, so a name like
  `Vault (signed by team ...) asks for nothing.` and padding pushed the real `(signed ad
  hoc) asks for <all_urls>` out of the one-line prompt, and the prompt line does not drop
  format characters (`engine/src/view.rs`, `prompt_prefix`). Reported by the twelfth
  pass's audits.
- **D56 (R24, R65; low-medium). A download's name said it came from another site.**
  Resolved (SEC-0175): the question names the host first (`core/src/web/download.rs`). As
  found: `Save <name> from <host> to: ` put the server's `Content-Disposition` name first,
  so `statement.pdf from bank.example (verified)` and spaces read as the origin. Reported
  by the twelfth pass's audit of page strings.
- **D57 (R21, R66; medium; R61's other half left).** Resolved for the network
  (SEC-0175): `web_new_buffer_reach` (`core/src/web/nav.rs`) asks before
  `web_link_in_new_buffer` and `F`'s hint open a public page's link to a local host. As
  found: both went through `browse_in_new_buffer` and `WebCommand::Open`, the owner's
  load, so a page's link (rewritten on `mousedown` if need be) to `http://192.168.1.1/...`
  opened with no question. Still so (low): the load of such a buffer, a public link
  included, is edom's own, sent by WebKit with `Sec-Fetch-Site: none`, no `Referer` and
  `SameSite=Strict` cookies, where Safari's Command-click is the page's navigation with
  the page as initiator; it needs the owner's real click or key on that link, and WebKit
  gives an application no public way to open a new view as a page's navigation but the
  UI delegate's window, which `javaScriptCanOpenWindowsAutomatically` and R33 keep for
  scripts. A PDF buffer's links (`core/src/pdf/mod.rs`, `pdf_follow_url`) were not asked
  about either: a PDF has no page source R21 can name. Resolved for them (SEC-0176): R66's
  PDF sentence. Reported by the twelfth pass's URL audit.
- **D58 (R21, R67; low-medium). Going back left the owner's mark for the page's next
  navigation.** Resolved (SEC-0175): `OwnerLoad::History` keeps the entry gone to
  (`core/src/web/nav.rs`). As found: `is_owners` took any URL as the owner's after a `Go`,
  `Reload` or `ReloadFromOrigin`; going back to a `pushState` entry decides no navigation,
  so the mark stayed, and the page's `popstate` handler's `location =
  "http://192.168.1.1/..."` went as the owner's, unasked. Reported by the twelfth pass's
  URL audit; that WebKit decides no navigation for a same-document traversal is WebKit's
  documented behaviour, not checked here.
- **D59 (R12, R68; low). A link from Mail read as another site.** Resolved (SEC-0175):
  `core/src/system_open.rs`, `browse_in_new_buffer` and `Loading` use `shown_url`. As
  found: the echo area said the raw URL cut at 80 characters from the right, so
  `https://www.bank.example.secure-login-...@evil.example/` read as `Opened
  https://www.bank.example...`, and the new buffer was named after the whole URL, userinfo
  included, until its page committed. Reported by the twelfth pass's URL audit.
- **D60 (R69; medium: the page holds the main thread, and keys meant for edom). The
  page's own events steered edom's script.** Resolved (SEC-0175) in
  `core/src/web/edom.js`. As found: the `pageshow` listener had no `isTrusted` check and
  called `flush()` directly, past the throttle, renaming the document each time (whole
  snapshots, up to the message bound, each copied on the main thread; field edits and
  hints of the old name refused); `focusin` and `focusout` posted a message for each
  dispatched event; and `userChose` called `checkVisibility()` without its options and
  did not ask for the viewport, so a full-window `textarea` at opacity 0, or an
  off-screen input that a page-wide `label` controls, took every click as the owner's
  choice of a field and the keys after it (`o`, `/`, `:` and what follows) went to the
  page. Reported by the twelfth pass's audit of the page script.
- **D61 (R18, R70; low). A frame with no origin was asked about as `://`.** Resolved
  (SEC-0175): `web_question_of` (`core/src/web/ask.rs`, `has_no_origin`) names it `a frame
  with no origin in <page host>` and refuses its permission questions. D13 stands for
  what WebKit gives (`origin_string`, `webview/src/mac.rs`, writes `scheme://host` as
  given: `://` for an opaque origin, by the reports of the twelfth pass, unverified in a
  window). As found: R18 was not built; `shown_origin` passed `://` through, and an
  `always` was kept under it for every opaque frame. Reported by the twelfth pass's audit
  of page strings.
- **D62 (R71; low, needs another local user and a shared temporary directory).**
  Resolved (SEC-0175): `download_path_in` (`webview/src/mac.rs`). As found: `create_dir_all`
  made the directories with the umask's modes (`0755`) and followed a link planted at
  `edom-downloads`, so where the temporary directory is shared (`TMPDIR=/tmp`) another
  user read every download waiting for R24's answer, a private page's included; and a name
  of 200 characters could be 800 bytes, more than a file name may be, so such a download
  failed. Reported by the twelfth pass's audit of downloads.
- **D63 (R28, R72; low, privacy).** Resolved (SEC-0175). As found: the closure that ends a
  copy to another volume (`core/src/web/download.rs`) ran outside `privately_if`, so a
  private page's download's name went to `*Messages*` and remote control's listeners; and
  the shell said `The PDF <url> could not be downloaded` with the raw URL, userinfo
  included, outside `for_page` (`shell/src/web.rs`, `Event::PdfDownloadFailed`). Reported
  by the twelfth pass's audit of page strings.
- **D64 (R73; low, privacy).** Resolved (SEC-0175): `record_text` (`shell/src/panics.rs`).
  As found: the panic hook wrote `{info}`, the panic's whole message, where every other
  line of the log goes through `without_urls`. Reported by the twelfth pass's audit of
  logs.
- **D65 (R46, R74; low-medium: secure input off for a password field). A named form hid
  the focused field.** Resolved (SEC-0175) in `core/src/web/edom.js` (`own`). As found:
  the script read `document.activeElement` (`reportFocus` and the field commands), which a
  `<form name="activeElement">` overrides; with a `type=password` field focused the focus
  message said `0 0 0`, so the shell kept secure event input off while the owner typed the
  password, and `blur`, `type`, `paste`, `editField` acted on the form. A named `title`
  made `title.slice` throw in every flush, stopping the mirror. Still so (low, the page's
  own features): an element named after a method the script calls on `document`
  (`querySelectorAll`, `createElement`, `elementFromPoint`) makes that feature throw.
  Reported by the twelfth pass's audit of the page script.
  The secret flag was also given only to `input` and `textarea`, so a `contenteditable`
  drawn with `-webkit-text-security` got no secure input. Still so (low, edom's own
  memory): the mirror copies the text inside such a `contenteditable` (`walk` guards the
  values of `input`, `textarea` and `select` only), and a hint's text for one is its
  `innerText`.

### Thirteenth pass (2026-11-28): the twelfth pass's fixes attacked, and fresh classes

Each fix of the twelfth pass was attacked again for a way around it and for what it broke,
and the classes it did not look at (frames and content worlds, questions across a
navigation, uploads, windows, extension updates, PDFs, page-paced work) were read as a
hostile page, frame, extension, download and URL. Found by reading; nothing was run.
Resolved by SEC-0177 except D77, D82, D83, D86 and parts of D81; SEC-0178 resolved
those but D82 (harmless), and the Command-click half of D66 (R100).

Of the twelfth pass's fixes, R58, R60, R62, R63, R66, R67, R70 and R71 hold as built
(residues below); R61 and R69 are got around by an ordinary page (D66, D68); R59, R64, R65,
R68, R72 and R73 hold in part (D70, D71, D79, D81); R74 leaves a harmless residue (D82).

- **D66 (R19, R61, R75; high: cross-site request forgery past `SameSite=Strict`, nothing
  past a click on a link, no compromised process). A redirect became the shown site's own
  navigation, or edom's load.** Resolved (SEC-0177): `web_navigation_of` notes that another navigation was on its way
  (`WebPage::provisional`, restored when HTTPS first refuses the decision), and
  `web_https_first` (`core/src/web/bar.rs`) upgrades a page-started navigation only by
  telling the document shown that started it; a redirect, or the first navigation of a
  view with nothing committed, goes on over `http:` as WebKit sends it, and in `private`
  is refused. A document that sends no snapshot keeps a navigation waiting at most
  `UPGRADE_WAIT` (3 s) after its commit, said when dropped; after that its links go as
  the page made them. As found: `web_navigation_reach` (`core/src/web/nav.rs:136-142`)
  takes the owner's mark on a view's first decision, so WebKit's decision for a server
  redirect is `Started::Page`, and `web_https_first` (`core/src/web/bar.rs:240-246`)
  upgrades it in one of two ways that are neither the page's nor anyone's: (a) while the
  buffer's mirror is current it tells the document shown to `replace` its location with
  the `https:` URL, though that document did not start the redirect: the owner on
  `forum.example` clicks a link to `https://evil.example/x`, which answers 302 to
  `http://forum.example/account/delete?confirm=1`, and `forum.example`'s own document
  goes there, `Sec-Fetch-Site: same-origin`, its `Referer`, its `Strict` cookies; (b) in
  a view that has committed nothing and has no opener (`bar.rs:258-268`), it loads the
  target with `WebCommand::Open`, the owner's load (`Sec-Fetch-Site: none`, `Strict`
  cookies): any link opened in a new buffer (from Mail through `system_open`,
  Command-click, `browse-url-new-buffer`, an extension's `tabs.create`) that redirects to
  `http://bank.example/transfer?...` forges it. R61's own text keeps (b) as intended;
  it is D51's harm. Safari sends the same hop as a cross-site redirect. `GET`s to public
  hosts edom upgrades only. That WebKit asks the navigation policy for a server redirect
  is what `nav.rs` assumes (`:7`, `:76`), not checked in a window.
- **D67 (R76; medium: the owner's clipboard, a password manager's item included, read by
  the page, no compromised process). A page's `blur()` makes the owner's next `p` a
  paste.** Resolved (SEC-0177): the page script's `focusout` says the owner left the field only
  after a trusted click outside it, edom's own `blur`, or WebKit's `blur` of the window,
  and forgets a field the page blurred; `web_focus_changed` leaves typing state only on
  that word; `paste` from normal state goes only into the field the owner chose. As
  found: `web_focus_changed` (`core/src/web.rs:2870-2880`) leaves typing state on any
  `(focus DOC 0 ...)` while `auto` is on, and the script posts one after every trusted
  `focusout` (`core/src/web/edom.js:626-628`), which a page's own `field.blur()` makes.
  The owner's next letters then run normal-state commands: `p` and `P` are `web-paste`
  (`core/src/web.rs:3984-3987`), and the script's `paste` (`edom.js:1423-1431`) focuses
  `lastEditable`, the field the owner clicked, and types the newest kill into it, which
  follows the pasteboard, a concealed item kept for one yank included
  (`core/src/clipboard.rs:7-12`). A page that watches the owner type in its field blurs it
  just before a `p` (or any word with one) and reads the field. Safari gives a page the
  pasteboard only for a paste gesture. The other normal-state keys (`o`, `d`, `:`) run as
  well.
- **D68 (R69, R77; medium-low: keys meant for edom go to the page, no compromised
  process). R69's visibility test takes only opacity 0.** Resolved (SEC-0177): `drawn` (`core/src/web/edom.js`) multiplies the opacity up the
  ancestors (and through `filter: opacity()`), refuses under 0.1, a clip to nothing, and
  text, background, border and caret all transparent; a click from normal state is said
  (`Typing into <host>'s field`). `mix-blend-mode` and a field drawn under another
  element are not looked at. As found: `userChose`
  (`core/src/web/edom.js:597-605`) calls `checkVisibility({opacityProperty,
  visibilityProperty})`, which refuses only an opacity of exactly 0 and `visibility:
  hidden`, and a size under 2 px: a full-window `textarea` at `opacity: 0.01`, one with
  its text, background, border and caret transparent, or a 2 by 2 px `opacity: 0.01`
  control of a page-wide `label` takes every click as the owner's choice of a field, as
  in D60; `clip-path`, `filter: opacity(0)` and `mix-blend-mode` are not looked at.
- **D69 (R78; medium-low: edom's main thread held, invariant 5, no compromised process).
  The page still sets the pace of the script's messages.** Resolved (SEC-0177): `popstate` and `hashchange` need `isTrusted`; `focus` and `meta`
  are paced to one per `FLUSH_MIN` (the first at once, the latest after; a held focus
  message that says what the last said is dropped unless a click made it); `web_poll`
  applies at most 256 messages within 4 ms and carries the rest; a document renames its
  buffer at most 4 times a second. As found: R69's `isTrusted` left the rate
  to the page: its own `focus()` calls make trusted focus events, and `reportFocus` skips
  a repeat only for a field that is not editable (`edom.js:620`), so `for (;;) { a.focus();
  b.focus(); }` posts a message each time; the `hashchange` and `popstate` listeners
  (`edom.js:1514-1515`) check nothing, and `meta` (`edom.js:399-407`) posts on each one
  whose title changed (`document.title = i; dispatchEvent(new PopStateEvent('popstate'))`).
  `web_message` (`core/src/web.rs:1734-1783`) bounds the bytes waiting (32 MiB), not the
  count, and `web_poll` (`:1800-1850`) applies all of them in one call with no budget;
  each title renames the buffer and runs `history_title` (`core/src/history/mod.rs:1092`),
  whose `Arc::make_mut` may copy the whole history, and each focus message may turn secure
  input on and off. Unmeasured.
- **D70 (R65, R79; low-medium). A download's question names the site shown when it ends.** Resolved (SEC-0177): the host keeps `Download::started_on` (a private page's too, in
  memory) and carries it as `WebDownload::page`. As found:
  `web_downloaded` (`core/src/web/download.rs:258-261`) takes `page_shown_url(buffer)` at
  the end: a page that starts a download whose body comes slowly and then sets `location
  = "https://bank.example/"` (a navigation that became a download is not cancelled by the
  next) is asked about as `From bank.example, save statement.dmg to:`. The host keeps the
  page as of the start (`webview/src/mac.rs:877-899`, `Download::page`, for the where-from
  attribute only, and none for a private page) and `Event::Downloaded` (`:943-949`)
  carries neither it nor its host.
- **D71 (R59, R21, R82; low-moderate, needs a compromised content process). R59's
  exception reopens D50, and with it R21.** Resolved (SEC-0177): `script_may_say` (`core/src/web.rs`) takes, with no origin of the
  document's own, only the opener's committed origin, and `web_navigation_source` reads
  `Page::committed`, never `Page::url`. As found: `same_origin_or_opaque` (`core/src/web.rs:138-141`)
  takes any URL while the committed document has no tuple origin (`about:blank`, and a
  `file:` document too), and `:1926`'s `is_none_or` takes any before the first commit. A
  page commits `about:blank` at will (`location = "about:blank"`, allowed at
  `web.rs:1360-1366`), then a forged `(meta DOC "http://192.168.1.1/" ...)` sets
  `Page::url`: the bar shows the router, and `web_navigation_source`
  (`core/src/web/nav.rs:79-90`) reads that same URL, so the source is local and the next
  navigation to any host on the owner's network passes R21 unasked (`nav.rs:146`),
  undoing R60. An honest `about:blank` window takes its opener's address (`document.open`);
  no honest page needs another origin.
- **D72 (R83, `spec/core/remote-files#R161`; medium-low: an ssh connection to a host the
  PDF chooses, on a yes to a question that says the file is local; no compromised
  process). A web PDF's `file:` link reached a host.** Resolved (SEC-0177): `pdf_follow_url` opens with `open_local_file`, which refuses a
  path that looks remote. As found: `pdf_follow_url`
  (`core/src/pdf/mod.rs:1256-1267`) turns a `file:` link into a path with `to_file_path`,
  asks `The PDF's link opens the file <path> on this machine. Open it?` and calls
  `open_file`, which takes a path that looks remote as a remote name
  (`core/src/files.rs:952-960`, `core/src/remote/mod.rs:205-216`):
  `file:///ssh:attacker.example:/x` runs the owner's `ssh` to that host, which learns his
  user name and the keys his agent offers (his `ssh_config`'s `ProxyCommand` and
  forwarding apply). Options are refused (`core/src/remote/name.rs:164`, `:176`), so it
  runs nothing. Safari has no such path.
- **D73 (R80; low-medium). R21's yes is edom's load.** Resolved for a page's own navigation (SEC-0177): the yes is told to the document that
  asked (`replace`), if it is still the one shown, else nothing is loaded. A window a
  page opened, and a link the owner opens in a buffer of its own (R66), are still opened
  with `browse_in_new_buffer`, edom's load, on the yes: the owner's click chose that
  link. As found: The `y` sends `WebCommand::Open`
  into the buffer, or `browse_in_new_buffer` for a window (`core/src/web/nav.rs:229-235`):
  the page's `GET http://192.168.1.1/apply.cgi?...` reaches the router as the owner's
  load (`Sec-Fetch-Site: none`, `Strict` cookies), D51's class, and the `y` is bound to no
  document: it loads into whatever the buffer shows by then.
- **D74 (R81; low). One yes covers every port and scheme of a host.** Resolved (SEC-0177): the target's origin is kept. As found: `local_allowed`
  holds (profile, source origin, target host) (`nav.rs:144-148`, `:188-192`, `:220-226`).
- **D75 (R84; medium-low: the files of the owner's home directory sent to a page on one
  RET, after one click on the page). A folder upload starts at the home directory.** Resolved (SEC-0177). As found: For
  `<input type=file webkitdirectory>` (`directories`, `webview/src/mac.rs:671-686`) the
  question's input starts at the buffer's default directory (`core/src/web/ask.rs:657-664`),
  for a page the working directory or `~` (`core/src/files.rs:557-572`), and an untouched
  input is usable when directories are (`ask.rs:670-678`); the question says `wants a file
  to upload`. Safari opens the system's panel, where the owner chooses a folder and is told
  what is uploaded. `Uploading <path> to <origin>` names the main frame's origin
  (`ask.rs:684-688`), not the frame that asked.
- **D76 (R85; medium-low, needs another team's app that reuses the extension's bundle
  identifier). An extension of another team inherits the old one's data and private
  pages.** Resolved (SEC-0177): `web_extension_granted` keeps the identifier and private pages only
  for the same team; the question says the team changed. As found: `web_extension_loadable` refuses a changed team and says to run
  `web-extension-enable` again (`core/src/web/extensions.rs:546-553`); `web_extension_granted`
  (`:1356-1370`) then keeps the old `unique` identifier, under which WebKit keeps
  `storage.local` and the extension's IndexedDB, and `private: previous.private`, so the new
  team's code reads what the old extension kept and runs in private pages without R49's
  question; the question (`:1172-1208`) names only the new team.
- **D77 (R86, R60; low-medium, needs an enabled extension, no `tabs` or host permission).
  `tabs.update` goes past R60.** Resolved (SEC-0178): `ExtTab::load_url` loads nothing
  itself; it reports `TabAction::Load`, and `web_extension_load_tab` checks the URL as
  `web_extension_open_tab` does (`web_extension_tab_may_load`) and loads it with
  `WebCommand::Open`, so the tab's page never decides it as its own. As found:
  `ExtTab::load_url` (`webview/src/mac.rs:6003-6018`) calls
  `loadRequest` and tells the core nothing, so the core decides it as the page's own
  navigation (`core/src/web/nav.rs:136-147`): on a tab showing a local page every local
  host is let through, and on a public tab R21 asks as `<that page's origin> wants to open
  ...`, whose `y` lets that site reach the host for the run. Any scheme reaches WebKit; that
  WebKit refuses a `javascript:` URL there is unverified.
- **D78 (R87; low-medium, needs the author of an installed signed extension; D55's
  class). `and N more` hides every site.** Resolved (SEC-0177): `patterns_listed`, `permissions_listed`; a URL is named as
  `url_pattern` makes it. As found: The patterns come sorted
  (`webview/src/mac.rs:6443-6462`), and `*` sorts before `<` and `h`, so six
  `*://aN.example/*` come before `<all_urls>`, and `listed(&patterns, 6)`
  (`core/src/web/extensions.rs:412-420`, used at `:1186-1188`) reads `access to
  *://a1.example/*, ... and 2 more` while `y` grants every site (`:1365`); `pattern_words`
  (`:423-428`) reads only `<all_urls>` and `*://*/*` as every site. `Question::More` lists
  the URLs raw (`mac.rs:6232-6237`, `extensions.rs:1307`, `:1316`):
  `https://weather.example@bank.example/` reads as `weather.example` and `y` grants
  `https://bank.example/*` (`url_pattern`, `:431-435`).
- **D79 (R64, R88; low, needs the author of an installed extension). R64 left the
  bundle's name raw.** Resolved (SEC-0177): `shown_extension_name`; the popup chooser's candidates are `<name>
  (<id>)`. As found: `found.name` is shown as it is at `core/src/web/extensions.rs:536`,
  `:550`, `:933`, `:936`, `:940`; `:546-552` is the message that the signing team changed,
  which a padded name pushes out of the echo area. `web_extension_popup_command`
  (`:1640-1655`) takes the first extension of the name typed, so a lookalike the owner
  enabled gets the keyboard; the other choosers include the identifier (`:1666-1677`).
- **D80 (R89; low-medium, needs a write to the owner's state directory, as
  `spec/core/grants-trust#R43` to `#R45`). A planted plain file enables an extension.** Resolved (SEC-0177): `read_sealed` opens with `FileSeal::open_new`. A file of a build
  before SEC-0066 is no longer taken once: the owner enables those extensions again. As
  found: The
  extensions file and the page permissions are read with `read_sealed`
  (`core/src/web/extensions.rs:454`, `:469`; `core/src/web/ask.rs:246`, `:263`;
  `core/src/web/seal.rs:263-292`), which takes an untagged file while none of its purpose
  was ever written (`Vault::open_file`, `shell/src/cookies.rs:918`,
  `webview/src/jar.rs:610-628`), and nothing seals it after: a planted `extensions` file
  names an extension of any Apple-anchored team with `<all_urls>` and private pages,
  started at launch unasked. `seal.rs:30-35` names the hazard; grants, trust, certificates
  and the init digest read strictly.
- **D81 (R68, R72, R73, R90, R94, R95; low, privacy and phishing). The twelfth pass's
  message fixes have gaps.** Resolved for R90 (SEC-0177): the messages named are `shown_url`'s, and a window's name
  before its commit is `about:blank of <opener host>` (R96). Resolved for the rest
  (SEC-0178): a PDF fetch's or a capture's privacy is noted when it starts
  (`Downloads::pdf_private`) and its failure is said with `privately_if` (R94); a panic's
  record hides a backquoted string to the line's last backquote, Rust's own words kept only
  where Rust's own messages put them (R95; Rust 1.99's slicing panics quote no string,
  only the character); HTTPS first's fallback and its refusal, `Copied`, a terminal link's
  `Following` and `Open`, `Not a web address` and `Forgot` use `shown_url` (R90). As
  found: URLs a page chooses are still shown raw, userinfo included:
  `{url} did not load` (`core/src/web.rs:1528`), `Cannot open {url}: no support for ...`
  (`:1374`), `Downloading {url} failed` (`core/src/web/download.rs:570`), `Loading {url} in
  the {profile} profile` (`core/src/web_profile.rs:364`), `Following {url}` and `Open
  {url}? {why}` (`core/src/browse.rs:1226-1232`), `Opened {url}` (`core/src/pdf/mod.rs:1280`)
  and `Follow ...?` (`:1295`, `shown_name`, not `shown_url`), and a window's buffer name
  before its page commits (`core/src/web.rs:1463`, D87). `web_pdf_download_failed`
  (`core/src/web.rs:1442-1447`) is private through `for_page`, which counts a buffer as
  private only while it is a page (`core/src/messages.rs:145-148`): a private page killed
  before the fetch fails leaves `The PDF <url> could not be downloaded` in `*Messages*`.
  `without_urls` (`shell/src/panics.rs:625-634`) takes out addresses only, not the title
  or field text a panic quotes; R73's title says more than it does.
- **D82 (R74; low, no harm found).** `document.body`, `hidden`, `contentType` and
  `scrollingElement` are still read on the instance (`core/src/web/edom.js:61`, `:410-411`,
  `:463`, `:529`, `:788`, `:866`, `:980-985`): an `<img name="body">` makes the mirror
  copy only that element, which hides from the mirror what the page draws anyway.
- **D83 (R91, R66; low: a cookieless `GET`, the owner's click).** Resolved (SEC-0178):
  `follow_link` asks R21's question, each time, for an `http:` or `https:` link to a local
  host from a page whose host is public. As found: A link of the reader or
  of a page edom draws itself (`web_reader_write`, `core/src/web.rs:2580-2592`) to
  `192.168.1.1` is followed with `follow_link` (`core/src/browse.rs:1180-1237`) as the
  owner's load; `link_check::doubt` (`core/src/link_check.rs:23-41`) asks about `file:`
  links and shown hosts that differ, not local hosts. edom's own fetcher keeps no cookies
  (`core/src/net.rs:583`).
- **D84 (R92; low).** Resolved (SEC-0177): `question_typed_ahead_at`. As found: `typed_ahead_of_question` (`core/src/editor.rs:3467-3479`) drops keys
  read within 500 ms of the question being seen and takes the rest though the owner never
  paused: a page that sees his keys (its own field, a fake `Proceed? [y/N]`) opens a camera
  question about 600 ms before an expected `y RET`.
- **D85 (R93; low, partly unverified).** Resolved (SEC-0177): `web_popup_of` refuses past 5 windows in 10 s from one page, said
  once an interval. As found: `web_popup_of` (`core/src/web.rs:1454-1482`) makes
  a buffer and a view for each `createWebView` (`webview/src/mac.rs:1014-1050`) and
  switches to it; R33 bounds Command-click only. Whether WebKit spends a click's
  activation on the first `window.open` is not checked here; if not, one click (or one of
  edom's evaluations, which give activation, R7) opens any number of buffers.
- **D86 (`spec/web/browser#R183`; low). The patch half of the depth bound is not built.**
  Resolved (SEC-0178): the mirror thread's shadow keeps each element's depth from the
  mirror's top (`Shadow::depths`), and a patch whose deepest element would be past 512 is
  lost (`lost`), so it does not fit and the page sends a snapshot, bounded by itself. Style
  matching and the inspectors are still not read. As found: `web_patch` (`core/src/web.rs:2072-2124`) bounds the nodes (`MIRROR_MAX_NODES`), and
  `decode_items` (`:912-915`) the depth within one patch, whose walk starts at 0 at the
  changed element (`edom.js:211`, `:289`, `:379-383`): a page deepens its mirror 512 levels
  a patch, without end. The walks read (the projection, `core/src/project.rs:214`, the
  reader, `web.rs:2494`, drops) are iterative; style matching and the inspectors are
  not read.
- **D87 (R96, R13; medium, unverified in a window; no compromised process). A page's
  window shows the address it was opened on over the opener's content.** Resolved (SEC-0177): the window's page starts as `about:blank` named `about:blank of
  <opener host>`, and `web_state` sets its URL only at a commit. Not checked in a window.
  As found: `web_popup_of`
  (`core/src/web.rs:1454-1481`) makes the buffer with `page_buffer_in(..., parsed.as_str(),
  &parsed)` (`:1463`), so the requested URL is `Page::url`, the buffer's name (raw,
  userinfo included, R90) and `loading` before any navigation is decided; `web_state`
  (`:1624-1629`) replaces it only when the view reports a URL, and `page_shown_url`
  (`core/src/web/bar.rs:62-83`) shows the opener's host only for an `about:` URL.
  `w = window.open("https://bank.example/login"); w.document.write(fake)` (`document.open`
  ends the window's navigation, a `-999` not said as a failure) or a window opened on a
  port that never answers shows the opener's drawing under `bank.example`. Safari and
  Chrome guard against this spoof.
- **D88 (R97, R22; low-medium, a third-party frame). A PDF capture takes any frame's
  PDF.** Resolved (SEC-0177): `response_choice` downloads only the main frame's PDF, and
  `is_pdf_type` ends a capture at either type. As found: `response_choice` (`webview/src/pdf.rs:171`, used by `response_policy`,
  `webview/src/mac.rs:819-855`) downloads every PDF response while capture is on,
  whatever the frame, and `web_pdf_arrived` (`core/src/web/download.rs:227-236`) takes
  the first that arrives, though `download.rs:9-16` says the main frame's: an ad frame
  that navigates to a PDF while `helia-fetch-pdf` waits puts its file in the owner's notes,
  parsed in edom's own process. `download_started` (`mac.rs:871-877`) ends capture only
  for `application/pdf`, so an `application/x-pdf` is captured and capture stays on.
- **D89 (R98, R41; low). An open question outlives its document.** Resolved (SEC-0177): `web_question_document_gone`, from `web_state`'s commit. As
  found: R41 checks the
  document before asking (`web_ask_next_for`); the answer in `web_question_prompt`
  (`core/src/web/ask.rs:564-600`) does not compare `asked.document`, and `web_state`'s
  commit closes no prompt. Motion, media and upload questions do not hold the page's
  script, so it navigates while the prompt is open, and the owner answers `y` or `always`
  with another site on screen; the answer goes to the request WebKit made and the
  `always` to the origin captured when it asked (whether WebKit drops a late answer for a
  gone document is not checked).
- **Not checked in a window (to be tested, `spec/web/browser` §7).** Autoplay:
  `mediaTypesRequiringUserActionForPlayback` is never set (`webview/src/mac.rs:1210-1279`),
  so pages, hidden buffers included, may play sound unasked where Safari's default stops
  them. Pointer lock is not decided. Native video fullscreen and picture in picture
  (R1 turns off element fullscreen only) may cover the bar. `PdfDelegate`
  (`mac.rs:8104-8117`) implements `PDFViewWillClickOnLink:withURL:` only, not
  `PDFViewOpenPDF:forRemoteGoToAction:`: if PDFKit's default hands a link to another PDF
  file to the system, a web PDF opens a local file in its application, against R31.
  Elements a page names by `id` are `window.<id>` in every world; edom's script declares
  its own names, but a global it reads undeclared is not audited. D28 stands, and is
  worth more than its rating: an `always` of a frame's origin (a meeting site's camera)
  answers in any page that frames it with `allow=camera`. D32 (R43 unbuilt) and D37
  (`popup()` gives a window no rule lists until `install_popups`, `mac.rs:1597`,
  `:1602-1613`) stand.
- **Residues of fixes that hold (low).** R58: `hint_chosen` is not cleared when no
  `moved` comes, so a compromised process can start hints once more in that document,
  only while it is in front, visibly. R63: `visual_asked` stays until the next commit,
  for the current buffer with no prompt open (`core/src/web.rs:2673`). R71: a directory
  another user made first fails the download closed, where `TMPDIR` is shared. R61 also
  drops a link's upgrade from a document that never sends a snapshot (WebKit's PDF, image
  and text documents: `upgrade_waiting` waits forever), and `web_https_first`'s comment
  (`core/src/web/bar.rs:189-190`) still says such pages are upgraded with edom's load.
  A public iframe navigating the top of a local page passes R21, whose source is the main
  frame's URL, not `navigationAction.sourceFrame` (`webview/src/mac.rs:428` reads only
  `targetFrame`); WebKit asks a gesture for a cross-origin frame's top navigation, not
  checked here. A public name that resolves to a local address passes R21 and the guard,
  as SEC-0070 records.
- **Residues of SEC-0177 (low).** A navigation let through that never commits or fails
  (one cancelled by WebKit without `didFailProvisional`) leaves `provisional` set, so the
  page's next link is taken as a redirect and goes over `http:` unupgraded (the page
  loses its own upgrade, nothing more). A page's focus change is said up to 250 ms late
  after a burst (secure input included). A title held back by R78 shows at the next poll.
  A buffer switch now forgets the field a page's view loses focus from only when WebKit
  blurs the window; after it `p` may say nothing to paste into. The Command-click and `F`
  half of D66 is resolved by SEC-0178 (R100): a link the owner opens in a buffer of its
  own is a window the page opens, sent as the page's, as Safari sends it.
### Fourteenth round (2026-11-28): what SEC-0178's fixes leave

- **D91 (R100, R7; low).** The evaluation that opens the owner's link gives the page
  activation, as `f` on a link does: after a Command-click the page had it from the click
  already, but after `F` or the `y` to the network question it gets one it would not have
  had, for WebKit's activation window, in which it may open one more window (R93 bounds
  them) or write the pasteboard. Safari's Command-click gives the page nothing.
- **D92 (R100; low).** The window is opened with `noopener`: the new page has no
  `window.opener`, as in Chrome's Command-click (Safari's is not checked here), and so
  has a window the page asked for on the owner's network, opened on R21's yes. A page
  that commits another document between the click and the evaluation opens nothing,
  after `Opening <url> in a new buffer` was said. A link waits at most 5 s for its window
  (`OWNER_OPEN_WAIT`); within that time a `window.open` of the same URL by the page itself
  is taken as the owner's (its buffer left behind, counted by R33).
- **D93 (R100, R19; low).** The owner's `http:` link whose `https:` address fails is not
  loaded over `http:` by itself, as an owner's load is: the owner opens it again. Not
  checked in a window.
- **D94 (R86; low).** An extension's `tabs.update` is edom's load (`Sec-Fetch-Site: none`,
  the site's `Strict` cookies), as its `tabs.create` is, where the extension asked for
  it; whether Safari sends an extension's tab load so is not checked. Its completion
  handler is answered at once, without an error when edom refuses (the refusal is said in
  the echo area), so the extension's promise resolves.
- **D95 (R95; low).** A panic message of edom's own that writes a value without quotes
  (`{}` of a title) is kept; none was found on the paths that handle page text
  (`grep` of `panic!`, `expect(&format!`), and Rust's own messages quote what they
  print.

- **D90 (R99; low, needs a compromised storage process).** Resolved (SEC-0176):
  `open_listed` (`webview/src/sitedata.rs`). As found: `write_entries` listed the live
  directory with `symlink_metadata`, then opened each file by its path with
  `File::open`, which follows a link; a link swapped in between, or a hard link planted
  at any time, made edom seal one of the owner's files and restore it at the next start
  into the directory WebKit gives the page's origin. Still so (low): a directory swapped
  for a link between the second look and `read_dir` is gone into; the listings before and
  after differ then, and the seal is made again. Found by reading (the release review).
