# Decisions: web pages in the system web view

Same format as `../decisions.md`. This implements decision 0013: real web pages are shown by
WKWebView, the page is mirrored into the tree, and keys go through edom's keymap first.
`browsing.md` is the built-in renderer, which stays for files, for hosts without a web view
and as what a second window on a page shows. Measured numbers are in the report of the work,
not here.

## WV-0001 Where the code is, and which side knows what

- **Date:** 2026-11-15
- **Decision:** Four layers, each ignorant of the one above it.
  - `webview/` (`edom-webview`): WKWebView behind a safe interface. Knows AppKit and WebKit,
    nothing of the editor. The only crate besides `edom-style` with `unsafe` (WV-0002).
  - `core/src/web.rs`: what a web page is to the editor. A queue of `WebCommand`s for a host
    to obey and `WebEvent`s for it to report; the mirror; the commands and keymap layers.
    Knows nothing of windows or WebKit. `core/src/web/edom.js` is the script a host injects.
  - `engine/src/engine.rs`: `WebSurface` and the methods a front end calls (WV-0004). No
    window-system dependency was added to the engine.
  - `shell/src/web.rs`: the translation between the two, about 250 lines, and the key gate
    (WV-0003). No browsing logic.
- **A host without web views** never calls `Engine::set_web_host(true)`, and everything is
  as before: `browse-url` fetches through `net.rs` and the built-in renderer draws. All
  earlier tests run that way and none was changed.
- **Which pages are web pages:** `http:` and `https:` URLs, when the host has web views.
  `file:` URLs stay with the built-in renderer (it reads through the file-system choke
  point; a web view would read the disk on its own). A buffer is one kind or the other for
  life: `browse-url` of the other kind from a page makes a new buffer.
- **`--no-web`** runs the shell without web views.

## WV-0002 Bindings, and where `unsafe` is

- **Decision:** `objc2` 0.5.2, `objc2-foundation` 0.2.2, `objc2-app-kit` 0.2.2 and `block2`
  0.5.1 (all already in the lock file through winit 0.30) and `objc2-web-kit` 0.2.2, the
  release that pairs with them. `Cargo.lock` went from 390 to 392 packages: `objc2-web-kit`
  and `edom-webview` itself. The newer 0.3 line of these crates is in the lock file too
  (through wgpu); it was not used because winit's views and windows are 0.2 types.
- **`unsafe`** is allowed in one module, `webview/src/mac.rs` (`unsafe_code = "deny"` for
  the crate, allowed on that `mod` item). The workspace keeps `forbid`, so `shell`, `engine`
  and `core` have none. Each block says why it is sound; the general argument (main thread
  only, generated bindings called with live objects, callbacks that only push to a queue)
  is at the top of the file.
- **The window** is found as the application's first window with a content view, not from a
  raw pointer: a pointer would have made `WebViews::new` unsound to offer as a safe
  function, or put `unsafe` in the shell. The shell has one window.
- **The flake** needed no change: the default SDK of the nixpkgs toolchain links WebKit.

## WV-0003 Keys: edom first, through the first responder and a key monitor

- **What was found** (the experiment is `webview/examples/keys.rs`): winit's content view
  and a WKWebView subview are ordinary sibling responders. Whichever is the window's first
  responder gets `keyDown:`. A click in the web view makes it first responder (AppKit does
  that before winit hears anything), and a page with an autofocused field makes its view
  first responder by itself when it loads. A WKWebView only acts on Command key
  equivalents while it is first responder. A local event monitor
  (`+[NSEvent addLocalMonitorForEventsMatchingMask:handler:]`) sees every key press of the
  application before any view, and a `makeFirstResponder:` made inside the monitor takes
  effect for that same event.
- **Decision:** who has the keyboard is the editor's state, and the first responder is made
  to agree with it at the last moment.
  - The key monitor asks, for each key press: does a page have the keyboard, and is this
    one of the keys edom keeps then? A key for edom makes winit's view first responder
    and goes on to it unchanged, so it arrives as an ordinary winit key event and takes the
    one path every key takes (`Engine::key_at`). A key for the page makes the page's web
    view first responder and goes on to WebKit unchanged. No event is synthesised,
    re-sent or swallowed, so IME, key repeat and dead keys behave as each view expects.
  - The monitor cannot borrow the engine (it runs inside AppKit's dispatch), so it reads a
    copy, the key gate: the surface that has the keyboard and the kept chords. The shell
    refreshes it after everything the engine does.
  - The shell also moves the first responder when the owner changes (so the caret shows in
    a field as soon as `i` is pressed), but not on every sync: a click gives the web view
    the keyboard before the editor has heard why.
- **In the core** (`Editor::web_keys_owner`): a page has the keyboard when its buffer is
  current, no prompt is open, and evil is in insert state. While it has, keymap lookup
  consults one layer, `web/insert`, and every key that layer does not bind resolves to the
  command `web-pass-key` ("the key goes to the page"). So `describe-key` answers truthfully
  for every key on a page, in both states, with the same lookup that dispatches.
  `web/insert` binds `ESC` (`web-normal`: back to normal state, and the page's field loses
  its focus), `s-h/j/k/l` and `M-x`. A user binds more keys there to keep them.
  *Revised: the core binds `ESC`, `M-x`, `s-r`, `<f5>`, `s-R`, the Edit keys (`s-c`,
  `s-x`, `s-v`, `s-y`, `s-a`), the zoom keys (`s-=`, `s--`, `s-0`) and `C-g`
  (`web-edit-field`) there; `s-h` and `s-l` come from the owner's configuration. ESC no
  longer blurs the field (WV-0062).*
- **Entering:** `i` (`web-insert`); `g i` (`web-focus-field`, the page's first text field);
  a click into a text field; a hint that lands on one. The page's script reports focus
  changes; a field the page focused by itself (a search box on load) does not get the
  keyboard, which is the difference between a click and `autofocus`. A page that was given
  the keyboard because a field got the focus loses it when the field does; after `i` it
  keeps it until `ESC`.
- **Evil off** (`--emacs`): there are no states, so the rule is the same one without the
  word "insert". The page has the keyboard while one of its text fields has the focus
  (click, `C-c i`, a hint) or after `M-x web-insert`, until `ESC` or until the field loses
  the focus. Otherwise the page keys of `page/emacs` and `web/emacs` apply (`SPC`, `DEL`,
  `l`, `r`, `g`, `C-n`, `C-p`, `C-s`, `C-c f`) and everything global.
- **Not handled:**
  - A key typed in the few milliseconds between a click into a field and the page's report
    of the focus goes to edom's normal state.
  - Without a menu bar (the shell removes winit's default menu so that `s-h` reaches the
    keymap) WebKit has no Edit menu to take `s-c`, `s-v`, `s-x`, `s-a` and `s-z` from. They
    reach the web view as key presses in insert state; whether WebKit acts on them without
    the menu was not tried.
  - `web-pass-key` run by the editor itself (a key injected by a script, where no real key
    press exists) types the character into the page's focused field with
    `document.execCommand('insertText')`; `RET` submits the field's form. Other keys do
    nothing there. A real key press never takes that path.
- **Alternatives:** forwarding the event to the other view by calling `keyDown:` on it
  (bypasses the input context of the view that should have had it); swizzling
  `-[NSWindow sendEvent:]` (winit already swizzles `-[NSApplication sendEvent:]`; a second
  layer of it for no gain); keeping the web view from ever becoming first responder
  (`acceptsFirstResponder` cannot be overridden without subclassing WKWebView, and typing
  into a page needs it to be first responder anyway).

## WV-0004 The host interface: a list of surfaces

- **Decision:** `Engine::web_surfaces()` returns every web surface there is, each with an
  id, the page buffer it shows, the window of the engine's layout it is in, a rectangle in
  frame pixels, whether it is visible, and whether it has the keyboard. The host makes its
  views agree with the list; `Engine::take_web_commands()` says what to do with them
  (`Open`, `Go`, `Reload`, `Stop`, `Close`, `Eval`, `Find`), and the host reports with
  `Engine::web_event` and asks `Engine::web_navigation`. `docs/engine.md` has the contract.
- **One surface per page buffer**, not per window. The mirror, the history and the commands
  are keyed by buffer; the window appears only in `WebSurface::window`, which is 0 today.
  Nothing in the interface, the key routing or the mirror assumes one page area: when the
  layout has several windows, each visible page buffer's surface carries its own
  rectangle, and the keyboard goes to the surface of the selected window (`has_keys`).
- **The same page buffer in two windows** (revised by WIN-0017: with a host it is
  in one window): a WKWebView is in one place. The selected window
  gets the surface; any other window showing that buffer shows the mirror through the
  built-in renderer, which needs nothing new because the mirror is an ordinary rendered
  form under the buffer's `document` element
  (`without_a_web_host_the_same_mirror_would_be_drawn_by_the_engine` in
  `engine/tests/web_surfaces.rs` draws one that way). It is text and structure without the
  page's own styling. A still picture of the web view would look right and be wrong
  (stale, and dead to the keyboard), so it was not chosen. Not built: there are no splits
  yet, and the engine's check "is this buffer drawn by a web view" is per buffer and has
  to become per window then.
- **Rectangles** come from the frame's layout (`Renderer::main_area`), so a surface is
  placed after the first frame and again after each frame; the shell converts to points.

## WV-0005 The view's history is the history

- **Decision:** WebKit's back-forward list is the source of truth. It holds what the
  editor cannot have: form contents, scroll positions, entries a script pushed, pages kept
  alive in WebKit's page cache. `Page::history` of a web page is a copy the host reports
  with every state change (64 entries each way at most). `browse-back` and
  `browse-forward` ask the view to go (`WebCommand::Go`); `browse-reload` and `browse-stop`
  likewise. The title is the view's and the script's (a page that changes its title later
  says so); the URL likewise, for pages that change it without loading.
- **Consequence:** edom cannot go back to a page the view has forgotten, and a web page's
  history is not replayed after a restart.

## WV-0006 The mirror

- **Decision:** The injected script (`core/src/web/edom.js`) reports the page as a
  filtered tree and keeps it current; `core/src/web.rs` holds it as nodes with authority
  `Mirrored` under the page buffer's `document` element, as the rendered form of the
  buffer. The buffer's text is its projection (OM-0011), so the link list, the node
  queries of protocol version 2, `buffer-substring` and yanking work on a live page
  without anything new.
- **What is mirrored:** landmarks and sections, headings, paragraphs, lists, tables,
  links (with absolute `href`), buttons, form fields (with their values, except password
  fields), images as their alternative text, `iframe` as a placeholder with its `src`, and
  text. Wrappers that only style (`span`, `b`, custom elements) are flattened into what
  they hold; a `div` is kept when it has text of its own after flattening. Hidden elements
  (`hidden`, `aria-hidden`, `display: none` through `checkVisibility()`), scripts, styles,
  SVG, canvas and media are left out. White space is collapsed as CSS would.
- **Ids.** The script numbers elements (a `WeakMap`, so an element keeps its number while
  it lives in the page). The number is the `edom-id` attribute of the mirrored element
  and the key of `Editor::web_node`. Node ids are stable for everything outside a patch;
  inside one the nodes are new and found again by their page ids.
- **Messages** are s-expressions (the protocol crate's reader; no new dependency), flat so
  that a deep page does not nest them: `(snap DOC TRUNCATED ITEM...)`,
  `(patch DOC (ID ITEM...)...)`, `(meta DOC url title)`, `(focus DOC editable user)`,
  `(hints DOC (label id kind text)...)`. `DOC` names the document and starts with the
  time it was made, so a late message of an earlier document is recognised and dropped.
- **Off the editor's thread:** the host hands each message over as a string. A thread
  (`edom-mirror`) parses it and builds the nodes with their final ids (`Fragment`,
  BR-0012); the editor's thread grafts. A snapshot is attached like a fetched page
  (pointer moves, projection built on the mirror thread). A patch cuts the old subtree out
  and grafts the new one in its place, and the page's new text and projection come with
  it: the mirror thread keeps its own description of each page's mirror (what a
  projection needs of every node, under the node's id in the tree) and projects that.
  `project.rs` has one walk for a tree, a fragment and such a description, so the three
  cannot disagree about what a page's text is. Projecting on the editor's thread after
  each patch (BR-0013's 1.2 ms a page) was tried first and measured at 1 to 12 ms for a
  17,500-node page.
- **A mirror edited here** (a Lisp command may remove or change mirrored nodes, BR-0005)
  is no longer what the mirror thread describes. The next patch notices from the tree's
  change journal, is not applied, and the page is asked for a snapshot, which overwrites
  the edit.
- **Not in the undo log**, not a transaction, and the buffer is not modified by it.
- **The script's world.** It runs in a `WKContentWorld` of its own. A page's scripts
  cannot see it, call `__edom`, or post to the `edom` message handler, so a page cannot
  forge its mirror or steer the editor. The label overlay of hints is in the page's DOM
  and a page could notice it.
- **Not mirrored:** frames other than the main frame; closed shadow roots; what CSS
  generates; computed styles. A change of visibility through a class is noticed (the
  script checks elements whose `class` or `style` changed, 500 a flush) but one through a
  stylesheet change or a media query is not until something else changes nearby.

## WV-0007 Bounds on the mirror

- **Decision:** The script bounds what it sends, so that a huge or restless page costs the
  editor a known amount.
  - A message has at most 20,000 items (elements and texts) and 512 Ki UTF-16 code units
    of text; a single text at most 8192 UTF-16 code units (the script counts JavaScript
    string lengths). A page beyond that is cut off in document order and the snapshot
    says so (`MirrorStats::truncated`).
  - At most one message per 250 ms. While a page keeps changing the wait doubles, to 2 s
    at most, and goes back to 250 ms when the page has been quiet.
  - A patch of more than 4,000 nodes is sent as a snapshot.
  - The core drops a message longer than 8 MiB (bytes of UTF-8) unread, and the mirror
    thread drops one of more than 20,000 items (`MIRROR_MAX_NODES`), so the bound holds
    even if the script breaks it (revised 2026-11-21, WV-0065).
- **What the editor's thread does per update:** copy the string out of WebKit (once, where
  the message arrives), and apply what the mirror thread built. The measured cost is in
  the report.

## WV-0008 Acting on the page: named commands that evaluate script

- **Decision:** Everything edom does to a page is a named command with an effect class
  that ends in `WebCommand::Eval` of a call into the injected script: scrolling
  (`web-scroll-*`, and every existing scroll command through `Editor::request_scroll`),
  `web-hint`, `follow-link`, `next-link`, `web-click`, `web-focus`, `web-set-value`,
  `web-focus-field`. Nothing comes back from an evaluation; what a script has to say it
  posts as a message. No call waits for a page.
- **Links are followed by the page**, not by the editor loading the `href`: the click
  handlers of the page run (single-page applications route that way), and the navigation
  that follows comes back through the policy check like any other (WV-0009).
- **Hints** (`f`): the script labels what can be clicked in the viewport (links, buttons,
  fields, things with `onclick` or a role), draws the labels, and reports them; the core
  matches typed keys in the layer `web-hint` and tells the script which element to
  activate. Labels are home-row letters, all of one length. A field that is hinted gets
  the keyboard.
- **Search** (`/`, `?`, `n`, `N`) uses WebKit's own find
  (`findString:withConfiguration:completionHandler:`), not the projection. It highlights
  and scrolls in the page, finds text the mirror left out or cut off, and costs the editor
  nothing. Searching the projection would have to map an offset back to a place in the
  page and scroll there by script. The projection is still searchable from Lisp.
- **Yanking:** `y y` copies the URL, `y t` the page's text as mirrored. The visual
  selection works on the projection but is not shown in the page. *Revised by WV-0015
  and WV-0018: visual state is the page's own selection, shown in the page.*

## WV-0009 Capabilities: every navigation passes the choke point; subresources do not

- **Decision:** `NetAccess::check` (`core/src/net.rs`) is asked before the editor tells a
  view to open a URL, and for every navigation a view wants to make, whoever started it: a
  click, a script, a redirect, back and forward, a frame. The web view's navigation
  delegate does not decide; it asks (`Engine::web_navigation`) and waits for the answer,
  which WebKit allows to come later. Schemes other than `http`, `https`, `about`, `data`
  and `blob` are refused. A navigation that asks for a new window is refused and loaded
  in the page's own view.
- **What bypasses it:** everything WebKit loads for a page without navigating. Images,
  stylesheets, scripts, fonts, `fetch` and XHR, WebSockets, beacons, prefetches, service
  workers. They go from WebKit's network process to the network and no delegate is asked.
- **What a content rule list could do** (`WKContentRuleList`; not built): rules are
  compiled ahead of time and matched in WebKit's processes, per URL pattern, resource
  type, first or third party and the domain of the page. A grant system could compile
  "this origin may load from these origins" into `block` rules with `unless-domain`, and
  recompile when grants change. It cannot ask the editor per request, cannot see request
  bodies, and its granularity is the URL. Cookies and storage are a different mechanism
  (`WKWebsiteDataStore`, one per principal if principals are to be kept apart).
- **Cookies and site data** are WebKit's default persistent store, so a login survives a
  restart. `--web-ephemeral` keeps them in memory; the tests use it. (Superseded by
  WV-0024: every store is in memory and edom keeps the cookies, encrypted.)
- **User agent:** WebKit's default with `Version/18.0 Safari/605.1.15` as the application
  part, because sites serve fallback pages to an agent that names no browser.

## WV-0010 Testing

- **In `just check`, with no window:** `core/tests/web.rs` plays the host (commands,
  events, key lookup in both states, the mirror from messages including ones recorded from
  the real script, hints, find, operations on mirrored nodes); `engine/tests/web_surfaces.rs`
  checks the surface list and that the engine draws nothing where a web view goes;
  `tests/integration/tests/web.rs` runs the control-Lisp commands against a mirrored page
  through the real Racket runtime; `shell` unit tests cover the test-script parser and the
  key translation.
- **`just test-web`** (needs the window server, not in `just check`): `shell/tests/web.rs`
  starts the shell with a script (`shell/src/script.rs`), serves fixtures with JavaScript
  from 127.0.0.1 and asserts on what the shell reports. The window opens without taking
  the keyboard (`--no-activate`). Plain `http:` to 127.0.0.1 from the unbundled binary
  works; App Transport Security did not interfere.
- **`just test-web-keys`** posts real key presses and mouse clicks through AppKit. They
  only arrive properly at a key window, so this one takes the keyboard for about two
  seconds and hides the application again.
- **`just measure-web`** prints key latency while pages load and what the mirror cost, on
  a release build.
- **Not verified:** the composite of the two layers on screen. `screencapture` of the
  window is refused without the screen recording permission, so the evidence is two
  pictures that agree: WebKit's own snapshot of the web view, and the engine's frame with
  the page's rectangle left empty.

## WV-0011 Nothing Apple-specific above the glue; what a Linux backend would implement

- **Decision:** The host interface in `engine/` and everything in `core/` name no AppKit
  or WebKit type: surfaces are ids and rectangles, commands and events are plain enums
  and strings, and the injected script uses only web-standard APIs plus one function to
  post a string. WKWebView appears in `webview/` and, through that crate's safe types, in
  `shell/src/web.rs`. So WebKit is the macOS backend, not a property of the design.
- **A Linux backend** (WebKitGTK, or WPE) would be a second implementation of what
  `webview/` offers the shell, about what `mac.rs` is:
  - make, place, show, hide and destroy a web view per surface inside the shell's window
    (a `WebKitWebView` widget over or beside the surface the engine draws to; with winit
    on Wayland this is the hard part, and may mean a GTK shell or an offscreen view
    composited by the engine);
  - `Open`, `Go`, `Reload`, `Stop`, `Eval`, `Find` (`webkit_web_view_load_uri`,
    `go_to_back_forward_list_item`, `evaluate_javascript` in a named script world,
    `WebKitFindController`);
  - inject `Engine::web_user_script()` at document start in a script world of its own
    with a message handler named `edom` (`WebKitUserContentManager`,
    `register_script_message_handler_in_world`). The script posts with
    `window.webkit.messageHandlers.edom.postMessage`, which WebKitGTK provides under
    the same name;
  - report load state, title, URL and the back-forward list (`load-changed`,
    `notify::title`, `WebKitBackForwardList`), and ask before every navigation
    (`decide-policy`, which may answer later);
  - decide who gets each key press before the view sees it, from the same key gate
    (a key controller in the capture phase on the window), and move keyboard focus
    between the editor's surface and the view.
- **Nothing in `core/` or `engine/` would change**, and the tests in `core/tests/web.rs`
  and `engine/tests/web_surfaces.rs` are the specification a second backend is held to.
  The windowed tests in `shell/tests/web.rs` are written against the shell's script
  steps, not against WebKit, apart from `click` and `post`.
- **Not looked into:** the differences between the two WebKit ports in what
  `checkVisibility`, `WeakRef` and `execCommand('insertText')` do; none is new.

## WV-0012 Lisp: the mirror is read with the node queries; the page is acted on with `set-attr`

- **Reading.** Nothing was added. A mirrored page is nodes like any others: `node-tag`,
  `node-role`, `node-children`, `node-attribute`, `node-text`, `node-authority` (which
  says `mirrored`), `buffer-offset-of` and `buffer-set-position!` work on it, and
  `buffer-substring` reads its text.
- **Acting, without a change to the wire.** Operations on a mirrored element of a live web
  page are requests to the page, carried by operations the protocol has:
  - `set-attr NODE "value" TEXT` sets a form field's value, as typing it would;
  - `set-attr NODE "edom-do" "click"` and `... "focus"` click the element (a link is
    followed, a button pressed) or focus it and scroll it into view;
  - `remove-node NODE` asks the page to remove its element (`zap-element` on a live page).
  They change nothing in the tree and log nothing: the page acts, reports, and the mirror
  follows. They are part of their batch: a batch that fails asks the page for nothing.
  Any other attribute set on a mirrored element is an edit of the mirror, as on a page
  rendered here (BR-0005), and lasts until the page next reports the element.
- **`edom-do` is a convention, not a good one.** An attribute that is never an attribute
  is how a verb gets through a protocol that has only nouns. The commands `web-click`,
  `web-focus` and `web-set-value` exist in the core and take a node id; what is missing
  is a way for Lisp to run a command by name with arguments. That would be a protocol
  change (a `run-command` request), which this work was told not to make; it is proposed
  in the report.
- **The command:** `page-next-heading` and `page-previous-heading`
  (`lisp/init/page-commands.rkt`; `] ]` and `[ [` in normal state on a page, `C-c n` and
  `C-c p` in any). They walk the mirror for headings with node queries, put the cursor on
  the next one, and ask a live page to show it. An outline of the page in a new buffer,
  the example the task gave, needs Lisp to make a buffer, which the protocol cannot do
  yet either.
- **Cost:** a walk is one query per node visited, each a round trip to the core. The
  command skips the subtrees that cannot hold headings (paragraphs, lists, tables), and
  overruns the invoke budget into the background on a large page, where the core keeps
  serving keys. A query that returns a subtree's elements by role would make it one round
  trip; also a protocol change, also proposed.
- **`zap-element` on a live page is not reversible**, though the command is declared so:
  the page removes its element and undo has nothing to put back.

## WV-0013 With window splits: the surface follows the selected window

- **Date:** 2026-11-15
- **Decision:** WV-0004's rule for one page buffer in several windows is built
  (`engine/src/view.rs`, `Engine::web_surfaces`; `docs/design/decisions/windows.md`, WIN-0013).
  For each web page buffer the frame picks one window of the current workspace: the
  selected window if it shows the buffer, or else the first that does. That window's box
  is left empty and is the surface's rectangle; `WebSurface::window` is its id. Every other
  window on the buffer draws the mirror with the built-in renderer. Selecting one of those
  moves the web view there with the next frame.
- **Keys.** Nothing changed in the routing. `Editor::web_keys_owner` is about the current
  buffer, which is the selected window's, so the keyboard follows the selection. In normal
  state on a page `C-h/j/k/l` and `s-h/j/k/l` are the editor's; in insert state the page
  has `C-h/j/k/l` and the editor keeps `s-h/j/k/l`, `M-x` and `ESC`
  (`meta_l_from_a_web_page_selects_the_window_to_the_right` in
  `tests/integration/tests/windows.rs`; `a_web_surface_is_in_the_window_that_shows_its_page`
  in `engine/tests/windows.rs`).
- **`web/insert` bound two commands that no longer exist** (`workspace-down`, `-up`); `s-j`
  and `s-k` are `next-buffer` and `previous-buffer` there now (WIN-0016).
- **Sessions.** A restored page whose URL a web view shows is opened with
  `WebCommand::Open`, when a window of the current workspace first shows it. The shell
  therefore restores the session after it knows whether it has web views (WS-0017).
- **Not checked in a window:** two windows on one live page, and a web view moving between
  windows as the selection changes, were exercised only through the engine's lists. The
  mirror drawn in the other window is unstyled text and structure, as WV-0004 says.

## WV-0014 Keys scroll by gliding

- **Date:** 2026-11-15
- **Context:** `j` and `k` moved the page three lines at once per key press. The user:
  "scrolling with j/k isn't smooth".
- **Decision:** A scroll asked for by a key is paid out over the frames that follow, in the
  page's script (`scrollGlide` in `core/src/web/edom.js`). Each frame moves a fixed share of
  what is still owed (time constant 70 ms, never slower than 90 pixels a second), so one key
  press eases out and a held key settles into a steady speed. A key in the other direction
  drops what was owed. `g g` and `G` glide the same way. Nothing of this is on the editor's
  thread: the editor sends one `Eval` per key as before.
- **Not gliding:** when the document is hidden, when the system asks for reduced motion,
  and when no frame comes within 250 ms (the remainder is then paid at once).
- **Also bound:** `d` / `u` and `C-d` / `C-u` scroll half a screen, `C-f` / `C-b` a screen
  (`web-scroll-half-down` and so on). `d` and `u` mean delete and undo elsewhere, and
  neither means anything on a page that is not the editor's to edit.
- **Alternatives:** CSS `scroll-behavior: smooth` through `scrollBy` (each call restarts
  WebKit's own animation, so a held key stutters); scrolling at a fixed speed while a key is
  down (needs key releases, which the keymap does not see).
- **Tested:** in a real web view by
  `text_is_selected_with_the_keyboard_and_keys_scroll_the_page` (`just test-web`): positions
  after the glide are those asked for. How it feels under the hand was not judged by a
  person.

## WV-0015 Visual state on a page is the page's selection

- **Context:** `v` on a web page put evil in visual state over the mirror's text, which is
  not what is on screen: nothing was shown and nothing useful could be copied. The user:
  "visual mode isn't super effective for browsing".
- **Decision:** On a web page `v` and `V` (`web-visual`, `web-visual-line`) start a
  selection in the page itself, and the layer `web/visual` binds the motion keys to
  commands that extend it with `Selection.modify`: `h l` (character), `j k` (line), `w e b`
  (word), `0 ^ $` (line boundary), `( )` (sentence), `{ }` (paragraph), `g g` / `G`
  (document), each with a count. `o` exchanges the ends, `y` copies and leaves visual state
  (the page posts the text; it goes to the kill ring), `ESC` / `v` / `C-g` leave. The page
  scrolls to keep the moving end in view.
- **Where it starts:** at the selection the page already has, when that is in view: a
  match of `/`, or a place that was clicked. So `/ words RET v` selects from the match.
  Otherwise at the start of the first line of text in view. After `ESC` or `y` a caret is
  left behind, and the next `v` starts there.
- **Evil's state is still the state:** the mode line says VISUAL, the context layer is
  chosen by it, and the buffer's own point and visual anchor are not used.
- **Limits:**
  - Evil keys that `web/visual` does not bind (`f`, `t`, `%`, text objects) still act on
    the mirror's text and show nothing.
  - A "line" is a line as laid out, a "word" is what WebKit calls one; `w` and `e` are the
    same motion.
  - The kill ring is not the system clipboard. edom has no clipboard integration yet, so
    text copied from a page cannot be pasted into another application.
  - There is no caret mode (moving without selecting).
- **Alternatives:** making the selection in the mirror and asking the page to show it
  (the mirror leaves out text the page shows and its lines are not the page's lines).

## WV-0016 Trackpad gestures and zoom

- **Context:** The user: "we also want trackpad shortcuts for browsing".
- **Decision:** The web view's own gestures are turned on
  (`allowsBackForwardNavigationGestures`, `allowsMagnification`): a two-finger swipe
  sideways goes back and forward in the view's history, a pinch magnifies, a two-finger
  double tap zooms to the block under the pointer. Gestures go to the view under the
  pointer whoever has the keyboard, and a navigation they start is reported through the
  navigation delegate like any other, so the page buffer's history and title follow.
  Two-finger scrolling already worked.
- **Zoom by key** is the view's page zoom (the page is laid out again for the width, as a
  browser's zoom does): `+` / `s-=`, `-` / `s--`, `=` / `s-0` (`web-zoom-in`,
  `web-zoom-out`, `web-zoom-reset`), in steps from 30% to 500%. `WebCommand::Zoom`. The
  size belongs to the page buffer, not to the site, and is not saved with the session.
- **Not verified:** the gestures themselves. A test cannot make a swipe or a pinch; the
  two properties are set and nothing more is known until a person tries them.

## WV-0017 A held `j` or `k` is the view's own key scrolling (revises WV-0014)

- **Date:** 2026-11-15
- **Context:** The owner tried WV-0014: "scrolling isn't that smooth with keyboard". Measured
  on a Wikipedia article with `j` arriving every 33 ms, as a held key does: the page's
  script gets a frame every 16 ms (WebKit caps `requestAnimationFrame` at 60 a second
  whatever the display does, and this display runs at 120), and the distance moved per
  frame wandered between 14 and 35 pixels, because every repeat of the key added a step to
  an easing curve. The editor's main thread was not the cause: its longest turn in the run
  was 11 ms and only 8 turns reached 4 ms (`EDOM_TRACE_STALLS`).
- **Decision:** A host that reports key releases (`Editor::set_key_releases`,
  `Editor::key_released`; the shell does) is sent `WebCommand::KeyScroll` when `j` or `k`
  goes down and again when it comes up. The shell hands the web view a press and a release
  of the Down or Up arrow key (`keyDown:` / `keyUp:` on the view itself, which need not be
  first responder). WebKit then scrolls as it does for a held arrow key: it runs in
  WebKit's scrolling code and not in page script, speeds up, holds one speed, and eases
  out on release. Measured the same way: 15 to 19 pixels a frame for the whole hold, a tap
  moves 40 pixels.
  - Any other key, the window losing the keyboard, and the buffer going away end the hold.
  - With a count (`5 j`), and for `d`, `u`, `C-f`, `C-b`, `g g` and `G`, the page still
    glides by script (WV-0014): those are distances, not holds.
  - A host that does not report releases (a test script, unless it says `press` and
    `release`) gets the stepwise glide for `j` and `k` too.
- **Costs:**
  - The page sees the arrow key. A page that takes arrow keys for itself (a slide show, a
    map, a game) gets them from `j` and `k`, as it would from the arrow keys in any
    browser.
  - The speed is WebKit's and cannot be set.
- **Not known:** how it feels. The numbers are positions sampled 60 times a second in a
  window that was not in front; nobody has looked at it.
- **Alternatives:** scroll-wheel events made up by the host at the display's rate (private
  event fields, and paced by the editor's own thread); CSS smooth scrolling re-aimed on
  every repeat (not tried; a held key still arrives in steps).

## WV-0018 The page has a cursor, and marks put it somewhere (revises WV-0015)

- **Date:** 2026-11-15
- **Context:** The owner, after trying WV-0015: "visual mode when browsing doesn't work
  well after scrolling either. I'd either like to see a cursor or I would like to have some
  like f that moves my cursor but doesn't click. say m? for marks, and then I can select".
  Starting at "the first text in view" picked the top-left of the window, which on most
  sites is a menu.
- **Decision:** both.
  - **A cursor.** The page's script draws one where the selection's moving end is: an
    orange block when nothing is selected, a bar at the moving end while text is. It is an
    element outside the body, so the mirror does not see it. It appears when a mark is
    chosen, when find lands on a match, when text is clicked, and stays through visual
    state.
  - **Marks.** `m` (`web-mark`) labels the start of every line of text in view, the way
    `f` labels what can be clicked, in blue instead of yellow. Typing a label puts the
    cursor there and clicks nothing. `v` or `V` then selects from it.
  - **`v` without a cursor in view** shows the same marks and goes straight on to visual
    state at the one chosen. "First text in view" is gone.
- **How lines are found:** the script asks WebKit which text is at each point of a grid
  over the window (`caretRangeFromPoint`), keeps the leftmost piece of text of each line
  of each block, and labels at most 400.
- **Limits:** the cursor is placed in document coordinates, so inside a box that scrolls
  on its own it stays behind when that box scrolls; marks are line starts only, so getting
  to the middle of a line is `v` and then motions; there is still no caret mode (moving
  the cursor without selecting).

## WV-0019 Passthrough: the page has every key

- **Date:** 2026-11-15
- **Context:** In insert state edom keeps `ESC`, the Command chords and `M-x`. A page that is
  a game or an application wants those, `ESC` above all. The owner's bar for browsing is
  games such as game.example with no added input latency.
- **Decision:** `I` on a web page (`web-passthrough`; `C-c I` with evil off) gives the page
  the keyboard as `i` does, and keeps one key only: `S-ESC` (Shift and Escape), which takes
  it back. The kept keys are those of the layer `web/passthrough`, so a user can choose
  another. While it lasts every key is `web-pass-key` to `describe-key`.
- **Latency:** as in insert state, a key the page gets is never handled by the editor: the
  key monitor makes the web view first responder and AppKit delivers the press and the
  release to WebKit.
- **Not verified:** with a real keyboard, and that `S-ESC` arrives as that chord through
  the key monitor. No game was played.

## WV-0020 An application bundle stamped with the system's SDK

- **Context:** The owner found the trackpad gestures choppy (a recording shows a swipe
  between pages drawn about 12 times a second) in edom and equally in `just web-bare`, a web
  view with nothing of edom around it. So the cause is how the process hosts WebKit, not
  the editor: its main thread was idle 91% of a ten-second sample taken during gestures. The
  binary is linked against the macOS 14.4 SDK of the nix toolchain and runs on macOS 27, as
  a bare executable. Apple's frameworks give a program built with an older SDK the
  behaviour of the older system.
- **Decision:** `just app` makes `target/edom.app`: the release binary in a bundle with an
  identifier, its build-version load command rewritten to say the running system's SDK
  (`vtool`), signed ad hoc (`scripts/make-app.sh`). A development bundle: it runs the Lisp of
  the checkout.
- **Not known:** whether this cures the gestures. Only the owner's hands can tell, and it has
  not been tried. The stamped binary starts, loads a page and scrolls it in a test.
- **If it does not:** the next suspect is winit's hosting of the view (a plain AppKit window
  with a web view and no winit would tell).

## WV-0021 The reader: the article in a buffer the editor draws

- **Date:** 2026-11-15
- **Context:** A web view shows a page as its site means it to look, and its text is the
  page's, reached through the page (WV-0015, WV-0018). For reading, the owner wants the
  article without the site around it ("Reader mode is a good idea").
- **Decision:** `g r` on a web page (`web-reader`; `C-c r` with evil off) opens a second
  buffer, named `Reader: <title>`, that the editor draws itself. Its content is written from
  the mirror, not fetched again: the mirror's `article` element, else its `main`, else its
  body, without navigation, forms, buttons, sidebars and the site's header and footer.
  Headings, paragraphs, lists, quotations, code, tables and emphasis are kept; links are
  kept and made absolute. It is set in one column (42 em wide, 18 px, line height 1.6).
- **What that buys:** the text is nodes of the tree and the buffer is an ordinary page of
  the built-in renderer. Point, every evil motion, visual state, search, yank, the link
  keys and the Lisp node queries work on it with no page script involved, and nothing of
  the site's runs.
- **Limits:**
  - No pictures: the mirror does not carry them.
  - It is the page as it was when `g r` was pressed; it does not follow the page.
  - "Article" is a guess from element names and roles. A site that marks nothing up gets
    its whole body minus what is recognisably navigation. There is no scoring of text
    density as Readability does.
  - The reader buffer has the page's URL, so reloading it (`R`) fetches the page with the
    built-in fetcher and shows the whole of it, and a session brings it back as the web
    page.
- **Tested:** the HTML it writes (`core/tests/web.rs`), the buffer it becomes
  (`engine/tests/web_surfaces.rs`), and once by eye on a Wikipedia article through the real
  web view.
- **Alternatives:** asking the page for its own reader view (WebKit has none to ask for in
  WKWebView); fetching the URL again and extracting (a second request, and not what a
  logged-in page shows); plain text in a text buffer (loses headings, lists and links).

## WV-0022 Three bundles to tell winit from WebKit; what winit does around a swipe

- **Date:** 2026-11-15
- **Context:** With the SDK-stamped bundle (WV-0020) the owner found the swipe between pages
  "a bit smoother but the animation is still slow". `just web-bare` (winit and one web view)
  was as choppy as edom before the bundle, so what is left is in the hosting of WebKit. AppKit
  follows the swipe (`trackSwipeEventWithOptions:`, which WebKit calls) in a loop of its own
  on the main thread, and the end animation's speed comes from how fast the scroll events
  arrive, so anything that delays them on the main thread slows it.
- **Decision:** an experiment, not a fix. `examples/plain.rs` (`edom_webview::run_plain_window`
  in `mac.rs`) is NSApplication, NSWindow and one WKWebView as the content view, with no
  winit, the same gestures and user agent; `--subview` puts the web view in a layer-backed
  plain view as winit's window does. `just apps` makes `target/edom.app`, `target/Plain.app`
  and `target/Bare.app`, all stamped and signed the same way (`scripts/bundle-lib.sh`,
  `scripts/make-example-apps.sh`). Swiping on one page in each tells the owner which layer
  is responsible:
  - Plain slow too: it is WebKit hosted by a third-party process on this system (or the
    nix-linked binary itself), not winit. Next: compare with Safari, then a binary linked
    against the system's own SDK.
  - Plain smooth, `Plain --subview` slow: the layer-backed superview. Next: give the web view
    a host view of its own rather than winit's content view.
  - Both plain variants smooth, Bare slow: winit's event loop. The suspects below.
  - Bare smooth, edom slow: edom's own work on the main thread during the swipe;
    `EDOM_TRACE_STALLS` now prints everything the loop does while AppKit is tracking.
- **What winit 0.30.13 does that the plain window does not** (none of it is known to cost
  time; all of it runs on the main thread inside AppKit's tracking loop):
  - `app.rs:22` swizzles `-[NSApplication sendEvent:]` for every event (cheap: a device-event
    match, and a Cmd key-up special case).
  - `observer.rs:208-226`: two run loop observers (after waiting, before waiting) in
    `kCFRunLoopCommonModes`, so they also fire in `NSEventTrackingRunLoopMode`: every
    pass of AppKit's tracking loop calls the application's `new_events` and, in
    `app_state.rs:369-404` (`cleared`), drains user events, delivers pending redraws
    (`RedrawRequested`) and `about_to_wait`. In edom that is a GPU frame whenever one is due.
  - `observer.rs:256-270`: a wake-up timer in common modes with a 0.1 µs repeat interval,
    re-armed in `cleared`; with `ControlFlow::WaitUntil` it fires at the deadline in the
    tracking mode as well.
  - `event_loop.rs:490-520`: each `EventLoopProxy` is a run loop source in common modes;
    `send_event` signals it and wakes the main run loop, during tracking too.
  - `window_delegate.rs:652`: winit's content view is made layer-backed and implements
    `drawRect:` (`view.rs:202`), and the web view is a subview of it, not the content view.
    The view is flipped (`view.rs:159`) and keeps a legacy tracking rect (`view.rs:165-196`).
  - `view.rs:662`: winit's view takes `scrollWheel:` without calling super; wheel events the
    web view passes up end there as `MouseWheel` (edom does nothing with them on a page).
  - `app_state.rs:107-137`: activation policy and `activateIgnoringOtherApps` at launch,
    skipped for a bundle; not a candidate.
- **In edom's own code:** no event monitor on scroll or gesture events (the only monitor is
  on key-down, `mac.rs` `set_key_filter`); `ControlFlow` is `Wait` unless a deadline is due
  (`shell/src/app.rs` `about_to_wait`); the present mode defaults to immediate, so a frame
  does not wait for the display. A web event during a swipe (navigation, title) can lead to
  a frame inside the tracking loop. No fix was made for that: it does not explain Bare, and
  nothing shows that it happens.
- **Not known:** anything about smoothness. Nothing here can make a real swipe or film the
  screen. The bundles start, were signed and stamped (`codesign -v`, `otool -l`), and the
  plain window loads a page and quits on its own (`--exit-after`).
- **Note:** AppKit opens command-line words it does not know as documents: the first plain
  window, given words that were not URLs, made LaunchServices put up "cannot be opened (-50)"
  dialogs. The plain example now registers `NSTreatUnknownArgumentsAsOpen = NO`. Neither
  winit nor edom sets it; whether they show the same dialogs was not tried.

## WV-0023 A web view keeps its size when hidden and while a panel is up

- **Date:** 2026-11-15
- **Context:** The owner: "toggling buffers with [Cmd-j] when there is a browser buffer gets
  weird", and "it resizes things with some info buffer or reader mode thing. same for splits
  with browsing". A windowed script (`web_views_follow_buffer_cycling_splits_and_the_which_key_panel`
  in `shell/tests/web.rs`, with a new `placed` condition and `print views` / `print windows`)
  cycled `s-j` / `s-k` over a text buffer, two pages and a reader buffer, split with
  `SPC w v`, `SPC w s` and `C-w v`, and deleted the windows again. Every view was always
  over the right window's box or hidden; the next-buffer order was not at fault either. Two
  things changed the size the page is laid out at:
  1. **Hidden views were shrunk.** A surface that is not visible has an empty rect, and the
     host placed the view at it (1 x 1 point) before hiding it. Each switch away from a page
     laid it out at one pixel wide, and each switch back at full size again: scroll position,
     `vh` layouts and sticky headers moved every time.
  2. **The which-key panel and a prompt's candidates take the bottom of the window area**
     (they are laid out above the echo area, so the windows get shorter, as in Emacs). For
     a text buffer that is a few lines fewer; for a web view it is a resize, so the page
     was laid out again when `g` of `g r` or `SPC` of `SPC w v` showed the panel, and again
     when it went.
- **Decision:**
  1. A hidden view keeps its frame (`WebViews::place_clipped`); only shown views are moved.
  2. `WebSurface` gains `clip`: the window's box as the frame drew it. `rect` is the box too,
     except while only the bottom of the window area was taken since the last frame without
     a panel (same drawing size, same window, the area's top, left and width the same, the
     area and the box shorter): then `rect` keeps the size it had then, from the top-left
     corner of the shorter box (`Engine::web_surfaces`, `WebRest`). The shell puts each
     WKWebView in a clip view of its own (layer-backed, `clipsToBounds`), sized to `clip`,
     with the web view at `rect` inside it, so the panel shows below and the page is cut off
     instead of laid out again. Anything else (a split, a resized window, another buffer)
     is followed as before. The size at rest is noted after every layout, also one whose
     frame could not be shown (an occluded window still lays out and places its views).
- **Next-buffer:** compared with the owner's Emacs (`keybinds.el`, `workspaces.el`):
  `s-j` / `s-k` are `next-buffer` / `previous-buffer` limited to the workspace by tabspaces'
  `buffer-predicate`, with no skipping of `*...*` buffers. edom's cycle is the workspace's
  buffers without the minibuffer, so nothing was changed.
- **Not changed:** after a key and before the next frame the views are where the last frame
  put them; that frame is what is on screen, and the frame after the key is drawn and the
  views moved in the same pass of the event loop.
- **Tested:** `a_web_surface_keeps_its_size_while_the_which_key_panel_is_up`
  (`engine/tests/web_surfaces.rs`) and the windowed test above; both failed before (a hidden
  view 2 x 2 pixels; 1784 x 821 instead of 1784 x 1118 under the panel). `just test-web`
  passes. Not looked at by the owner, and the trackpad (WV-0022) was not tried with the clip
  view in between.

## WV-0024 Cookies at rest: in-memory stores and an encrypted jar of edom's own

*Revised by WV-0059: `default`'s other site data is kept too, sealed between runs.*

- **Date:** 2026-11-16
- **Context:** The owner: "Get cookies and things sandboxed and stored with the same level of
  security used by chrome or Firefox." Every web view used WebKit's default persistent
  `WKWebsiteDataStore` (WV-0009), so the jar was a plain `0644` file
  (`~/Library/HTTPStorages/<id>.binarycookies`) and local storage, IndexedDB and the HTTP
  cache plain files under `~/Library/WebKit/<id>/WebsiteData` and `~/Library/Caches/<id>/WebKit`,
  readable by every process of the owner (security review F-02). The browsers for
  comparison: **Chrome** on macOS keeps `Cookies` (SQLite) with each value encrypted with
  AES-128-CBC under a key derived from a random password kept in the login Keychain
  ("Chrome Safe Storage"); names, hosts and expiry are plain; local storage and the cache are
  not encrypted. **Firefox** keeps `cookies.sqlite` in plain text; only saved logins are
  encrypted (`key4.db`, with a primary password optionally). **Safari** keeps its data in a
  sandbox container that macOS protects: since macOS 14 another app reading it needs the
  owner's consent ("would like to access data from other apps") or Full Disk Access.
- **Options:**
  - **(a) In-memory stores, cookies saved by edom, encrypted.** Each profile (WV-0025) is a
    `WKWebsiteDataStore.nonPersistentDataStore`, so WebKit writes nothing to disk for it. edom
    reads the store's cookies from `WKHTTPCookieStore` (`getAllCookies`) when its observer
    says they changed and when edom quits, and writes them to one file per profile,
    sealed with AES-256-GCM from `ring` (already in the lock file through rustls; no new
    crate). The 256-bit key is a random generic password in the login Keychain ("edom Safe
    Storage", never synchronised), as Chrome's is. At start each profile's jar is opened and
    its cookies are set into the store before any page of that profile loads. What is lost:
    everything else a site stores. Local storage, session storage, IndexedDB, service
    worker registrations and their Cache Storage, the HTTP disk cache, HSTS and Alt-Svc
    entries, media keys and WebKit's resource load statistics live only while edom runs and
    are gone at quit. Sites that keep a login only in local storage or IndexedDB (rather than
    a cookie) ask to log in again after each restart; pages load cold after a restart (no
    cache); a host reached by `http:` is not upgraded by an HSTS entry from an earlier run
    (WebKit's preloaded list still applies, and `browse-url` assumes `https`). Protection:
    the cookies are unreadable without the key, and the key is released by the Keychain only
    to edom's code signature (or after the owner allows it); a file swapped in from another
    profile or edited fails authentication. Effort: small to medium, all in edom.
  - **(b) A sandboxed helper application that owns the web views.** A second bundle with the
    App Sandbox entitlement hosts every WKWebView and keeps a persistent store in its own
    container, which macOS protects as it protects Safari's. Feasibility for a third-party
    app on macOS: WebKit has no public API to draw a web view into another process. The
    views would be shown either through Core Animation's remote layers (`CAContext` in the
    helper, `CALayerHost` with its context id in edom; private API, what Chromium and WebKit
    itself use, may change with any macOS release) or as a window of the helper kept over
    edom's window (cross-process child windows do not exist in AppKit: z-order, focus,
    Spaces, Mission Control and full screen would all be wrong). With remote layers the
    helper's views sit in an off-screen window, which WebKit treats as occluded and
    throttles unless told otherwise (private again). Every key, click, scroll, trackpad
    gesture, IME composition and drag would be serialised and replayed in the helper as
    synthesised `NSEvent`s, losing the gestures WV-0016 relies on and the native text input
    of form fields; `<select>` menus, context menus and the find bar would be windows of the
    helper. The mirror messages, navigation policy (WV-0009), the key gate (WV-0003) and the
    rule lists would cross a process boundary (XPC, or a socket with the s-expression
    framing). Invariants touched: input never blocks (5) needs the key gate to stay in edom
    and every crossing asynchronous; one capability system (4) gains a second principal
    holding every page; one tree (1) is unchanged (the mirror is messages already). The
    helper also needs a stable signature: a sandbox container is tied to the code
    requirement of the app that made it, and an ad hoc signature changes with every build.
    Effort: large (weeks), with private API on the critical path.
- **Decision:** (a), now, as the default for every run. (b) stays a design (P-21 option 1),
  worth it only if edom becomes the only browser and a supported remote-view API appears;
  nothing found made it cheap. For a bank that needs more than (a), the `banking` profile is
  not saved by default (WV-0025) and Safari stays the fallback (P-21 option 3).
- **What (a) does and does not protect,** against another process of the owner (the attacker
  of F-02):
  - Protected at rest: every cookie of every saved profile, values, names, hosts and flags
    alike (Chrome leaves all but the value in plain text). The `banking` profile by default
    and `private` always are never written at all.
  - Not protected: what a process can get by running edom itself. Without the hardened
    runtime (F-05, P-19) a process can start edom with `DYLD_INSERT_LIBRARIES`, and its code
    runs inside the process the Keychain trusts. Chrome is signed with the hardened runtime,
    so P-19 is needed to be at Chrome's level on this point. Nor is the key protected from a
    process the owner lets through a Keychain prompt, nor memory from a debugger the owner
    has authorised, nor anything from root or from a process with Full Disk Access.
  - Unchanged: WebKit's WebContent and Networking processes are sandboxed by WebKit; the
    cookies are in WebKit's network process while edom runs, as in Safari.

## WV-0025 Profiles: `default`, `work`, `banking`, `private`

*Revised by WV-0034: only `default` and `private` remain.*

- **Date:** 2026-11-16
- **Context:** Security review P-14 and P-15. One store for every page means a page of one
  part of the owner's life sees the cookies of every other, and the bank's session is in
  the jar a tracker's is.
- **Decision:**
  - Four fixed profiles, each one in-memory `WKWebsiteDataStore` for the run (WV-0024),
    shared by the pages of that profile: `default`, `work`, `banking` and `private`. Pages of
    different profiles share nothing WebKit keeps per store (cookies, storage, cache,
    service workers). `private` is one store for all private pages of a run (as Chrome's
    incognito windows share one), never saved. `banking` is not saved by default, so it is
    empty after a restart; `(run-command "web-set-profile-saved" "banking" "yes")` in the
    init file keeps it like the others. `default` and `work` are saved; either can be turned
    off the same way. A profile that is not saved has its jar removed when edom quits.
  - A page buffer belongs to one profile, `default` unless chosen; the core keeps it
    (`Editor::web_profile`) and the session saves it with the page, so a restored page comes
    back in its profile. `browse-url-in-profile` asks for a profile and a URL (from Lisp it
    takes both); `web-switch-profile` moves the current page to another profile, which
    reloads it there. A new window a page asks for opens in the page's own view (WV-0009),
    so in its profile.
  - `--web-ephemeral` stays: no jar is read or written, every profile is in memory only.
  - The host gets the profile with `WebCommand::Open`; WebKit's side is
    `WebViews::create(view, profile)`. A view whose profile's cookies have not been set yet
    is made at once but does not load until they are (`WebViews::open_profile`), so a
    restored page never starts logged out.
- **Site data (P-15):** `web-site-data` lists, for every profile, the sites that hold data
  and what kinds (WebKit's `fetchDataRecordsOfTypes` on the profile's store), in the buffer
  `*web site data*`. `web-clear-site-data` removes everything one site stores in one profile
  (in a page it offers the page's profile and host), `web-clear-profile` everything a
  profile stores, after a yes-or-no question. A clear is saved to the jar at once.
- **Not done:** pinning a site to a profile (`bank.example` always in `banking`), the
  profile in the mode line (left to the mode-line work; `Editor::web_profile` is there for
  it), profiles of the owner's own naming.

## WV-0026 The key in the Keychain, the files, and ad hoc signing

- **Date:** 2026-11-16
- **Decision:**
  - **Where the code is.** The Security framework calls (`SecItemCopyMatching`,
    `SecItemAdd`, `SecItemDelete`) are in `webview/src/mac.rs`, one of the three modules
    where `unsafe` is allowed (P-20 chose between this and `/usr/bin/security`; a secret on a
    child's standard output is one more copy, and `security`'s ACL would trust
    `/usr/bin/security`, which any process can run). The jar's format, the sealing and the
    file handling are safe Rust in `webview/src/jar.rs`, behind a `KeyStore` trait whose
    test implementation keeps the key in memory.
  - **The item.** A generic password, service `edom Safe Storage`, account `cookies`: 32
    random bytes from `ring`'s system generator. `kSecAttrSynchronizable` false and
    `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`. The data protection keychain
    (`kSecUseDataProtectionKeychain`) is tried first; it needs a keychain access group
    entitlement, which an ad hoc signed program cannot have, so on `errSecMissingEntitlement`
    the item goes in the login keychain, whose ACL trusts the program that made it. The key
    is read on a thread of its own, since a Keychain prompt blocks the caller; pages wait
    for it, input does not. A refusal (the owner presses Deny) is not "no key": edom then
    neither reads nor writes any jar in that run and says so, and only an item that is not
    there at all is created.
  - **The file.** One jar per profile, `<web dir>/<profile>/cookies.jar`: the magic
    `edom-jar`, a version byte, a random 96-bit nonce and the AES-256-GCM ciphertext and tag;
    the additional data is the magic, the version and the profile's name, so a jar copied
    to another profile fails. The plain text is one cookie a line, tab-separated and escaped.
    Written by a thread of its own, to a fresh `0600` file renamed over the old one; the
    directories are `0700` (existing ones are tightened). A jar that does not authenticate
    is renamed `cookies.jar.bad`, kept for the owner, and the profile starts empty. The web
    dir is `~/Library/Application Support/edom/web` (`--web-dir`); a scripted run has none
    unless given one. The session file and the undo histories are written `0600` as well
    (F-07, F-08).
  - **Ad hoc signing.** The login keychain's ACL names the creating program by its
    designated requirement, which for an ad hoc signature is the code's hash: every rebuild
    is a stranger to the item, and the first read after a rebuild shows the Keychain's
    "edom wants to use your confidential information" prompt (Always Allow makes it quiet
    until the next build). That is accepted: one prompt per build. The clean fix is a stable
    identity (P-19): with a self-signed code-signing certificate in the login keychain,
    `EDOM_SIGN_IDENTITY="edom local signing" just app` signs with it, the requirement names
    the certificate, and the prompt is asked once. Creating the certificate is the owner's
    to do; edom never touches the keychain's trust settings. One way, with the system's
    LibreSSL (the `openssl` part was tried; the import and the trust were not):

    ```sh
    d=$(mktemp -d) && /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
      -keyout "$d/k.pem" -out "$d/c.pem" -subj "/CN=edom local signing" \
      -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=critical,codeSigning" \
      && /usr/bin/openssl pkcs12 -export -inkey "$d/k.pem" -in "$d/c.pem" -out "$d/i.p12" \
           -passout pass:edom -name "edom local signing" \
      && security import "$d/i.p12" -k ~/Library/Keychains/login.keychain-db -P edom -T /usr/bin/codesign \
      && security add-trusted-cert -r trustRoot -p codeSign -k ~/Library/Keychains/login.keychain-db "$d/c.pem"; \
      rm -rf "$d"
    ```

    The first start of a bundle signed that way still asks once (the item was made by an ad
    hoc build); Always Allow then holds across builds.
  - **Tested:** the ignored Keychain test, run once on this machine from the ad hoc signed
    test binary: the data protection keychain answered `errSecMissingEntitlement` to the
    add, as expected, and the item went into the login keychain, was read back and removed,
    with no prompt (the program that makes an item is on its ACL). Everything else uses the
    in-memory key store and `--web-test-key`.

## WV-0027 Moving the old plain jars into the encrypted one

- **Date:** 2026-11-16
- **Context:** The owner is logged in to sites in the old persistent store and should stay
  logged in. Four of edom's identities have written stores: `local.edom.app` (the bundle),
  `edom-shell` (the bare binary), `local.edom.bare` and `local.edom.plain` (the example
  bundles of WV-0022).
- **Decision:** At start, when a web dir and a key exist, edom looks for
  `~/Library/HTTPStorages/<id>.binarycookies` of those four identities and nothing else. It
  reads them itself (CFNetwork's binary cookie format, parsed in safe Rust in
  `webview/src/legacy.rs`, bounds checked): instantiating WebKit's default store to read
  them would make WebKit write them again. The cookies are merged into the `default`
  profile's jar (for the same host, path and name the newer creation time wins; expired
  ones are dropped), the jar is written and read back and decrypted, and only then are the
  old files of each identity that parsed removed:
  `~/Library/HTTPStorages/<id>.binarycookies`, `~/Library/HTTPStorages/<id>/`,
  `~/Library/WebKit/<id>/WebsiteData/`, `~/Library/Caches/<id>/WebKit/`, then
  `~/Library/WebKit/<id>` and `~/Library/Caches/<id>` if that left them empty. A file that
  does not parse is left where it is, with everything else of its identity, and named in
  the echo area. Nothing of any other identifier is looked at. The example bundles use
  in-memory stores from now on, so nothing makes plain jars again; if an older build does,
  the next start moves them in again. Local storage and IndexedDB of the old store are not
  carried over (WV-0024: they are not kept at all now).
- **Tested:** on a temporary home with jars written in the binary format by the test. The
  parser was also run once, read only, over the four real jars on this machine (counts
  printed, no names or values): all four parse, 94 cookies, 9 of them expired. The move
  itself has not run on them: it runs at the owner's next start of edom (not a scripted
  run, not one given `--web-dir` or `--web-ephemeral`), says what it did in the echo area and
  prints each removed path on standard error.

## WV-0028 The browser bar is the mode line; HTTPS first; no top-level `data:`

- **Date:** 2026-11-16
- **Context:** The owner: "Can we use the modeline for urls and the other browser bar stuff.
  Think compact zen browser as inspo." Zen's compact mode hides the toolbar and keeps a thin
  loading line; the address is not on screen. The security review asked for an indicator
  (P-02, F-11) and HTTPS first (P-03, F-10). The owner then said no to an editable URL in
  the minibuffer, so the bar only shows; `o` / `browse-url` are as they were.
- **Decision:** the mode line of a window that shows a page (a web view's or the built-in
  renderer's) is the bar (`engine/src/bar.rs`, `ui.css`):
  - left: the evil state, then a **padlock** for `https:` whose certificate was trusted and
    whose content all came over secure connections; **"not secure"** (in a warning colour)
    for `http:`; **"mixed"** when the web view saw content over `http:` on an `https:`
    page; nothing for `file:` and before the first document arrives;
  - the **host**, its registrable domain in bold and the subdomain dimmed, then the port and
    the **path** dimmed and shortened (`/wiki/…/WebKit`, at most 32 characters; nothing for
    `/`; no query or fragment); then the **title**, which gives way first when the window is
    narrow, then the path. The buffer's name is not repeated (it is the title);
  - a **progress line** two pixels high along the top edge, in the cursor's colour, as long as
    the load has come (WebKit's `estimatedProgress`); a third of the line for a page the
    editor fetches itself, which has no estimate;
  - right: `‹` / `›` when the history goes back / forward, the zoom when not 100%, the
    blocker, a slot for the page's profile (`bar::page_profile`, `None` until profiles
    exist), and the rest as PICK-0013.
  The padlock is two boxes (a shackle and a case) in the text's colour, not a glyph: Menlo has
  none, and the emoji would come from a colour font. The registrable domain is the last two
  labels, or three under `co`, `com`, `org` and the like of a two-letter country: the public
  suffix list would be exact, and is a large dependency for one emphasis.
- **Where the facts come from:** `WebViews` observes `estimatedProgress` and
  `hasOnlySecureContent` with key-value observing (`Event::Progress`, `Event::Security`), so
  nothing is polled per frame. On each state report but a navigation's start it reads
  `serverTrust` and copies the subject of each certificate of the chain
  (`SecTrustCopyCertificateChain`, `SecCertificateCopySubjectSummary`). It does not evaluate
  the trust again: `SecTrustEvaluateWithError` may go to the network and must not run on the
  main thread, and with no authentication delegate WebKit fails every navigation whose
  certificate it does not trust, so a document that arrived over TLS was trusted. Checked
  live: `https://example.com` reports a chain of four (leaf `example.com`). `web-page-info`
  (`g l` in normal state on a page, `C-c l` with evil off) shows the full URL and the
  certificate's subject and issuer in the echo area.
- **HTTPS first** (`core/src/web/bar.rs`): a main-frame navigation of a web view to `http:`
  on a public host name on the default port is refused and the `https:` URL loaded instead;
  if that fails, the `http:` URL is loaded, the host is remembered for the session, the echo
  area says so and the bar says "not secure". An `https:` page that redirects to `http:` on
  the same host is let through (no loop). A host typed without a scheme into `browse-url`
  (`example.org`, `127.0.0.1:8000/x`) goes to `https:` first and to `http:` if that fails.
  Not upgraded: IP addresses, single labels (`localhost`), `.local` and `.localhost` names
  and explicit ports, which are rarely served over TLS and are not a network attacker's.
  The security review asked to *ask* before falling back; it falls back with a message, as
  Chrome's HTTPS-Upgrades do, since a prompt in the middle of a navigation would hold the
  page. A full HTTPS-only mode with a prompt is left.
- **`data:`** as the main frame's document is refused with a message ("Refused a page's
  navigation to a data: URL"); frames may still use it. Edom never loads one itself, so every
  such navigation is a page's. Checked live: WebKit asks the navigation delegate about a
  page's `location.href = 'data:…'`, and the page stays.
- **Cost:** computing a page's mode line is 1.0 µs at the median and 2–4 µs at p99 in a
  release build, the same as a file's; a frame in which only the progress line moved
  restyles one element and costs 14 µs of CPU against 6 µs for an unchanged frame
  (`docs/design/measurements.md`). It used to be 14 µs for a page alone, all of it asking direnv
  about a buffer with no file, which pages no longer do.
- **Tested:** `core/tests/web_bar.rs` (the indicator from fake events, progress, history,
  HTTPS first and its fallbacks, `data:`, `web-page-info`); `engine/src/view/tests/bar.rs`
  (the text, contrast of the warning and dimmed colours on both themes' mode lines);
  `engine/src/render/tests/bar.rs` (pixels: the progress line, padlock, "not secure",
  "mixed", light and dark); `shell/tests/web.rs`
  `the_bar_shows_real_progress_and_security_and_https_first_falls_back_to_http` (real
  WebKit: progress reports up to 1000, the https attempt at a plain HTTP server falls back
  to http, `data:` refused) and `a_real_https_page_shows_the_padlock_and_its_certificate`
  (needs `EDOM_WEB_NETWORK=1`).
- **Not done:** a `web-certificate` buffer with the whole chain and dates; the reasons a
  page is mixed; mixed content on the built-in renderer's pages (it is called secure when the
  page came over `https:`); HTTPS first for the built-in renderer; a prompt before falling
  back; the profile in the slot.

## WV-0029 Every bundle is signed with the Apple Development certificate

- **Context.** An ad hoc signature changes with every build, so the Keychain asked for the
  cookie key after each rebuild (WV-0026). The owner's keychain already holds an Apple
  Development certificate.
- **Decision.** `sign_app` (`scripts/bundle-lib.sh`) signs with `EDOM_SIGN_IDENTITY` when
  set (`-` forces ad hoc), else the first `Apple Development:` identity that
  `security find-identity -v -p codesigning` lists (by hash), else ad hoc. It signs the
  other executables in `Contents/MacOS` (`edom-edit`) first, then the bundle, with
  `--timestamp=none` (no network call per build; a development build is not notarized),
  and prints what it signed with. Errors are no longer swallowed. The designated
  requirement is now `identifier "local.edom.app" and anchor apple generic and certificate
  leaf[subject.CN] = "Apple Development: …"`, which stays the same across builds, so after
  one Always Allow the Keychain stops asking. `codesign -v --strict` passes.
- **Alternatives.** A self-signed "edom local signing" certificate (the WV-0026 command):
  it needs a trust change in the keychain, and the existing certificate does the same job.
  A Developer ID: only if edom is handed to anyone.
- **Not done.** The hardened runtime (P-19).

## WV-0030 A UI delegate that asks: permissions, dialogs, uploads (P-01)

- **Date:** 2026-11-16
- **Context:** Security review F-06 and P-01: no `WKUIDelegate`, so permissions, dialogs and
  uploads were whatever WebKit does without one.
- **Decision:**
  - Every view's `Delegate` is also its `WKUIDelegate`. Camera and microphone
    (`requestMediaCapturePermissionForOrigin`), device motion, `alert`, `confirm`,
    `prompt` and `runOpenPanelWithParameters` become `Event::Ask` with a request number;
    the completion handler is kept and called later by `WebViews::answer`, as `decide`
    does for navigations. A view that goes answers its open questions with a refusal (WebKit
    raises if a handler is released uncalled).
  - The core (`core/src/web/ask.rs`) asks in the minibuffer, one question at a time, with
    the origin in front (`bank.example wants the camera: y / n / always for this site`,
    `bank.example says: … (RET)`, `… asks: … (y or n)`, `… wants a file to upload:`);
    `http://` stays in the origin shown, and a frame's origin says which page it is in.
    Questions that arrive while another prompt is open wait for it. A prompt left without
    an answer (`C-g`, `ESC`) refuses: no permission, Cancel, no text, no file. The page's
    text is put on one line and cut at 300 characters. Nothing blocks the input loop: the
    page waits for its answer (WebKit's dialogs are synchronous for the page only).
  - `always` grants are kept per profile and origin in `<web dir>/permissions` (`0600`, the
    web dir `0700`; a scripted run has no web dir unless given one, so its grants last for
    the run), `private` grants for the run only. `web-permissions` lists them,
    `web-revoke-permission` takes one or all back (no keys).
  - An upload is one file per answer, named in edom's file prompt with completion, even
    when the page allows several; a directory only when the page asks for directories.
  - Notifications: WebKit offers pages `Notification` but asks an application's views
    nothing, so `requestPermission` never settled. A page-world user script in every frame
    makes `Notification.permission` `denied` and `requestPermission` answer `denied` at
    once. A page can undo it only for itself, and nothing is shown either way.
  - Geolocation is never asked about: WebKit asks an application's delegate through no
    public method and refuses without one.
- **Checked live:** alert, confirm (yes and left), prompt with its default, an upload
  (`shell/tests/web.rs` `dialogs_uploads_and_permissions_are_asked_in_the_minibuffer`).
  The camera could not be: without `NSCameraUsageDescription` WebKit gives pages no
  `navigator.mediaDevices` at all, and with it (tried once in a bundle) WebKit asked macOS
  for the camera (TCC) on the page's request and the process was killed before edom's
  question was answered: a binary started from the test harness has the harness as its
  responsible process, which has no usage description. So the media
  question is tested in the core only (`core/tests/web_ask.rs`) and the bundle offers no
  camera or microphone (SEC-0053).
- **Not done:** a list of grants in a buffer; remembering a `no`.

## WV-0031 The WebKit settings, said out loud (P-05)

- **Date:** 2026-11-16
- **Decision:** every view's configuration sets `fraudulentWebsiteWarningEnabled` true and
  `javaScriptCanOpenWindowsAutomatically` false, and the view `isInspectable` false unless
  the run was started with `--web-inspectable`. `WebViews::settings` reads the three back
  from the view; test scripts print them (`print settings`), and both new windowed tests
  check them, the popup's view included.
- **Not verified:** whether Safe Browsing warnings appear in a view of a non-Safari
  application.

## WV-0032 A window a page opens is a page of its own (P-04)

- **Date:** 2026-11-16
- **Context:** WV-0009 loaded a navigation that asks for a new window in the page's own
  view, which loses the opener: OAuth and 3-D Secure windows report back to
  `window.opener` and close themselves.
- **Decision:**
  - The navigation policy lets a new-window navigation through when its URL would be let
    through (`http`, `https`, `about:blank`, `blob`; never `data:` or another scheme).
    WebKit then calls `createWebViewWithConfiguration`; the delegate makes a web view with
    the configuration WebKit gives (the opener's process and data store, so its profile,
    and `window.opener`), with a delegate, a content controller and the injected scripts of
    its own, under a temporary id from `1 << 48`. `WebViews::take_events` puts it in the
    window; `Event::Popup` asks the host for a page, and `Editor::web_popup` makes a new
    page buffer in the opener's workspace and profile, shown in the selected window. The
    shell renames the view to the buffer (`WebViews::adopt`, and the events of the same
    batch). `window.close()` (`webViewDidClose`) removes the buffer and shows the opener
    again.
  - "Next to its opener" is read as: the opener stays alive and is the buffer shown again
    when the window closes. A split was the alternative; it was not chosen because a
    popup that takes half the frame each time is more than an OAuth window needs.
  - A window a script opens without a click or a key press is refused by WebKit before any
    of this (`javaScriptCanOpenWindowsAutomatically` false, WV-0031). Script edom runs with
    `evaluateJavaScript` counts as a gesture, so hints (`f`) can open a `target=_blank`
    link.
- **Checked live:** `a_window_a_page_opens_gets_a_buffer_and_the_opener_stays`: an
  automatic `window.open` is blocked; a clicked one gets a buffer in the opener's profile,
  has `window.opener`, posts to it; `window.close()` returns to the opener; a
  `target=_blank` link opens its own buffer.

## WV-0033 A narrower mirror (P-11)

- **Date:** 2026-11-16
- **Decision:** `edom.js` leaves out the value of a field whose `autocomplete` has a
  `cc-*`, `one-time-code`, `new-password` or `current-password` token, and of any field that
  was ever `type=password` (a weak set; `type` and `autocomplete` are now watched, so a
  "show password" toggle re-mirrors the field without its value). A `select`'s chosen
  option follows the same rule. In the `private` profile (WV-0034) a prelude script in the script's
  world (`web_profile_script`, given to `WebViews::create` and inherited by the profile's
  popups) sets `__edomOptions.formValues = false`, and no form value is mirrored. A hint's
  text never includes a field's value (A-09).
- **Checked live:** `secrets_in_forms_stay_in_the_page`.

## WV-0034 Two profiles: `default` and `private` (revises WV-0025)

- **Date:** 2026-11-16
- **Context:** The owner: for now there are only two web profiles.
- **Decision:**
  - `WEB_PROFILES` is `default` and `private`. `work` and `banking` are gone from the
    commands (`browse-url-in-profile`, `web-switch-profile`, `web-set-profile-saved`,
    `web-site-data`, `web-clear-profile` refuse them as unknown), the site-data listing and
    the tests. A session that names one of them brings the page back in `default`.
  - What was planned or built for `banking` is `private`'s: no form value is mirrored
    (WV-0033); `clipboard-yanks-only` is on by itself while a private page is open
    (SEC-0051); HTTPS first never falls back to `http:` on a private page (SEC-0054); a
    private page is not kept in the session at all, its address included; and it was
    already in memory only, never saved, one store per run.
  - Jars of the removed profiles on disk (`<web dir>/work/cookies.jar`,
    `<web dir>/banking/cookies.jar`) are left as they are: not read, not written, not
    removed (the quit-time removal of unsaved profiles only goes over the two profiles that
    remain). The owner may delete them by hand.

## WV-0035 Safari web extensions from the installed applications, enabled one by one

- **Date:** 2026-11-16
- **Context:** A probe (kept privately) ran a password manager's Safari web
  extension unmodified in a plain WKWebView host (`WKWebExtension`, macOS 15.4). The owner
  wants that for any Safari web extension, not as a hack for one.
- **Decision:**
  - The shell looks, on a thread of its own at start, in `/Applications` and
    `~/Applications` for `*.app/Contents/PlugIns/*.appex` whose `NSExtension` names the
    extension point `com.apple.Safari.web-extension` (`edom_webview::find_web_extensions`,
    which reads the `Info.plist` with `NSBundle`). Each one's code signature is checked
    there (SEC-0060) and the list goes to the core (`Editor::web_extensions_found`). An
    extension's id in edom is its bundle identifier.
  - Nothing runs until the owner enables it. `web-extensions` lists them: name, bundle id,
    team, enabled or not, the profiles it runs in, and why one does not run (signature
    refused, another team, not installed, WebKit's error). `web-extension-enable`
    (external) chooses one with completion; the host reads it (`WKWebExtension
    extensionWithAppExtensionBundle:`), and the minibuffer says what it asks for and asks
    "Grant all and enable it? (y or n)" (WV-0036). `web-extension-disable` (local) stops it
    everywhere, closes its own pages and forgets what it was granted. No keys.
  - The enabled set is kept in `<web dir>/extensions` (`~/Library/Application
    Support/edom/web/extensions`, 0600, the directory 0700, through the file choke point):
    one `extension` line per enabled extension (bundle id, team, the identifier of its base
    URL, private or not) and one `grant` / `deny` line per answer. A scripted run keeps it
    in memory. At every start an enabled extension is read and started again without a
    question, if its signature is still valid and from the team recorded when it was
    enabled; otherwise it is not loaded and the message says why.
  - `--web-extension-apps DIR` (only with `--script`) replaces the two directories, accepts
    ad hoc signatures and keeps storage in memory: for the windowed test.
- **Alternatives:** reading `manifest.json` ourselves (WebKit reads it anyway, and an appex
  may localise it); loading any extension directory (an unsigned directory is code nobody
  vouches for); Safari's own enabled set (not readable by another application).

## WV-0036 Permissions are asked as Safari asks, in the minibuffer, and remembered

- **Date:** 2026-11-16
- **Decision:**
  - Enabling shows the extension's name, its team (or "signed ad hoc"), its API
    permissions and its match patterns (`<all_urls>` reads "every site"), and asks one
    question: grant all and enable, or not. `n` and leaving the prompt (`C-g`, `ESC`) leave
    it disabled.
  - What the extension asks for later (`promptForPermissions`,
    `promptForPermissionToAccessURLs`, `promptForPermissionMatchPatterns` of the controller
    delegate) becomes `WebExtensionEvent::Ask` with a request number; the completion
    handler is kept in the host and called with the subset allowed when the core answers
    (`WebExtensionCommand::Answer`), as the UI delegate's questions are (WV-0030). Questions
    wait for a free minibuffer, one at a time; nothing waits for them but the extension.
  - `y` and `n` are both remembered per extension (`grant` / `deny` lines), so the same
    question is answered from the file next time; a URL is remembered as its site's pattern
    (`https://bank.example/*`). A question left unanswered is refused and asked again the
    next time the extension asks.
  - Every one of these prompts is owner-only (SEC-0059).
  - At start the context is given the saved answers (`setPermissionStatus:` granted or
    denied explicitly, for permissions and match patterns).
- **Not done:** when an update of an extension asks for new permissions, it starts with the
  old grants and asks for nothing until it asks at run time; Safari asks at update.

## WV-0037 One extension controller per profile; storage kept in `default` only

- **Date:** 2026-11-16
- **Context:** WebKit injects content scripts only into views whose `websiteDataStore` is
  the controller's `defaultWebsiteDataStore` (the probe's first failure). edom has one
  in-memory store per profile (WV-0024, WV-0034).
- **Decision:**
  - Each profile has its own `WKWebExtensionController`, made the first time a view of the
    profile is, with the profile's store as its default store; every page view's
    configuration gets its profile's controller (`setWebExtensionController:`). The cookie
    jar design is unchanged: the stores stay in memory and edom keeps the cookies.
  - `default`'s controller is made with `configurationWithIdentifier:` and a fixed UUID
    (`EXTENSION_STORAGE_ID` in `shell/src/web.rs`), so extension storage (`storage.local`,
    the IndexedDB of its pages and background) survives restarts. WebKit keeps it in the
    application's directory under `~/Library/WebKit/`; `~/Library` and `~/Library/WebKit`
    are 0700 here (checked 2026-11-16). Exactly where under it was not looked at, since no
    test may write there. Each extension's context gets a stable unique identifier, a
    random UUID made when it is first enabled and kept in the extensions file, so its base
    URL (`webkit-extension://<uuid>/`) and its storage are the same each run and differ
    between installs (a page cannot tell from the URL which extension it is).
  - `private` gets a controller with `nonPersistentConfiguration` and a window that says
    it is private. No extension runs there unless the owner allows that one
    (`web-extension-private`, owner-only, off by default); its context there has
    `hasAccessToPrivateData`. A scripted run keeps `default`'s extension storage in memory
    too.
  - The controllers exist only in runs that look for extensions: the owner's real run, and
    the test that names its own directory.

## WV-0038 Tabs are page buffers; an extension's own pages are page buffers too

- **Date:** 2026-11-16
- **Decision:**
  - Every page view is a `WKWebExtensionTab` (`ExtTab` in `webview/src/mac.rs`), and the
    edom frame is one `WKWebExtensionWindow` per profile. The tab answers its URL, title,
    loading state, web view, window and index, and whether it is selected; `loadURL`,
    `reload`, `goBack` and `goForward` act on its view (the navigation is put to the
    core's policy like any other); `activate` and `setSelected` ask the core to show the
    buffer; `close` asks it to kill the buffer. The host tells the controller about each
    tab when its view is made and when it goes (`didOpenTab`, `didCloseTab`), and about the
    window at once (`didOpenWindow`, `didFocusWindow`).
  - The core decides the rest. Before the host takes its commands (`take_web_commands`) it
    says which page is shown (`WebExtensionCommand::Activate`: the buffer of the selected
    window when it is a web page; another buffer leaves the active tab as it was), and
    after each state a page reports, whether its URL, title or loading state changed
    (`TabChanged`, passed to `didChangeTabProperties`: `tabs.onUpdated` with
    `status: complete`). Both only when the host hosts extensions
    (`set_web_extension_host`).
  - `tabs.create`, `windows.create` (one buffer per URL; the window is the profile's) and
    the options page become `WebExtensionEvent::OpenTab`: a new page buffer in the
    extension's profile, made current unless the tab is to open in the background; the
    host keeps WebKit's completion handler until the core names the buffer (`TabOpened`),
    whose view it has made by then. Allowed URLs: `http(s)` through the network choke
    point, `about:blank`, and the extension's own pages, of its own base URL only.
  - An extension's own page (`webkit-extension://`) is shown by a view made from the
    context's `webViewConfiguration` (a plain configuration shows a blank page), with
    edom's delegates for navigation and dialogs and none of edom's scripts: it is not
    mirrored into the tree. The navigation policy lets a main frame go to a
    `webkit-extension:` URL only in such a buffer, to its own extension's pages; frames of
    any page may load one (WebKit allows only what the manifest makes web accessible). Such
    a buffer is not kept in the session.
- **Checked live:** `a_safari_web_extension_runs_in_the_pages_once_enabled`: injection,
  `runtime.sendMessage` both ways, `tabs.create` opening a buffer, `tabs.query` finding the
  shown page active.

## WV-0039 The action popup floats over the page and has the keyboard

- **Date:** 2026-11-16
- **Decision:**
  - `web-extension-popup` (`g p` in `web/normal`, `C-c C-p` in `web/emacs`; both were free)
    shows the action popup of the extension that runs in the page's profile; with several,
    it asks which. The host puts the context's `actionForTab:` `popupWebView` (WebKit
    makes and loads it) in a view of its own at the top right of the window, 400 by 600
    points or what fits, above the pages, and gives it the keyboard.
    `action.openPopup()` (`presentPopupForAction`) shows it the same way.
  - While the popup is shown over the buffer shown and no prompt is open, the key filter
    gives every key to it except those of the layer `web-extension-popup` (`ESC` and
    `C-g`, both `web-extension-popup-close`); `describe-key` reports them there, and the
    page does not have the keyboard meanwhile. A prompt that opens (an extension's
    question) takes the keyboard back until it closes. Leaving the page closes the popup,
    as does the extension (`window.close()`, noticed when the action no longer has that
    view).
  - A badge text (`didUpdateAction`) is kept per extension and profile
    (`Editor::web_extension_badges`). *Revised: the mode line's `web-extensions` segment
    shows each badge after the extension's first word; a click on it runs
    `web-extension-popup`.*
- **Checked live:** the popup's page loads, messages the background, which finds the shown
  page as the active tab; the popup's view has the keyboard; `ESC` takes it away. Typing
  into it was not posted (only `just test-web-keys` posts real keys).
- **Alternatives:** a side window or a buffer for the popup (it is made for a small panel,
  and Safari closes it when it loses the focus); `popupPopover` (an `NSPopover`, a second
  window for AppKit's key handling).

## WV-0040 WebKit's extension classes without bindings

- **Date:** 2026-11-16
- **Decision:** the pinned `objc2-web-kit` 0.2.2 predates `WKWebExtension`, so its classes
  are reached by name (`AnyClass::get`) and messages are sent with `msg_send!` with the
  header's types (macOS 27 SDK), each block with its reason. The three protocols a host
  implements are declared with `extern_protocol!` and no methods; `declare_class!`
  registers the methods and, in debug builds, checks each selector against WebKit's
  protocol. Errors from these classes are `WKNSError` proxies, which forward messages, so
  objc2's debug check of `localizedDescription` panics; they are read with `objc_msgSend`
  itself (`error_text`). Where the classes do not exist (before macOS 15.4) the shell
  hosts no extensions. `objc2-foundation` got the features `NSBundle` and `NSUUID`;
  nothing new in the lock file.

## WV-0041 Command-R, F5 and Command-Shift-R reload in every state

- **Date:** 2026-11-16
- **Context:** `R` reloaded only in a page's normal state. The owner asked for the browser
  keys, working also while the page has the keyboard.
- **Decision:** `s-r` and `<f5>` run `browse-reload`, `s-R` runs the new
  `browse-reload-from-origin` (external), bound in `page` (any state, rendered pages too)
  and in `web/insert`, so the key gate keeps them from the page in insert state.
  `WebCommand::ReloadFromOrigin` is WKWebView's `reloadFromOrigin`: WebKit asks the server
  again with `Cache-Control: no-cache` and does not use its cache; a plain reload revalidates.
  A page the editor renders itself has no cache, so there the two are the same. Not in
  `web/passthrough`: a page given every key keeps Command-R.
- **Checked live:** `command_r_reloads_and_command_shift_r_reloads_from_the_server`, which
  reads the request's headers back from the test server.

## WV-0042 `C-g` edits a page's field in a buffer (edit-indirect, "It's All Text")

- **Date:** 2026-11-16
- **Context:** The owner wants to write long text for a page's form in an edom buffer.
  Before this, `C-g` in a page's insert state went to the page (the layer `web/insert`
  binds only what edom keeps), where WebKit does nothing with it. `ESC` leaves insert state
  and stays so.
- **Decision:**
  - `C-g` in `web/insert` runs `web-edit-field` (local): the page's script answers
    `(field DOC ID KIND LABEL VALUE)` for the focused `input`, `textarea` or
    contenteditable element (its `innerText`). A buffer `*edit <page title>: <label>*` is
    made in the page's workspace with that text, shown in the selected window, Markdown
    highlighting, evil's normal state; the page is put back in normal state. An answer no
    command asked for opens nothing. The same field asked for twice shows the open buffer.
  - `C-c C-c` (and `Z Z` in normal state), `web-edit-field-commit` (external, P-18):
    `__edom.writeField(id, text)` sets an input's or textarea's value through the
    prototype's setter and dispatches `input` and `change`, as `setValue` does; a
    contenteditable element gets `innerText` and an `input` event (`insertReplacementText`).
    The page answers `(written DOC ID OK)`; the buffer goes and the page is shown again
    only then. If the page shows another document than the field was read from (the
    mirror's document name), or the page buffer is gone, writing back is refused here; if
    the field is no longer connected (or became a secret's), the page says so. In each case
    the buffer stays with its text. `C-c C-k` (and `Z Q`), `web-edit-field-abort`: the
    buffer goes, the field is untouched.
  - **Secrets (P-11, WV-0033):** the script answers `secret`, without the value, for a
    field that is or was `type=password` or whose `autocomplete` has a `cc-*`,
    `one-time-code`, `new-password` or `current-password` token; the core checks the
    mirror's `type` and `autocomplete` of the element again. Read-only and disabled fields
    and selects are refused; values over a million characters too.
  - **Private profile:** allowed. The value crosses to the editor only on the owner's
    `C-g`; the buffer has no file (so no undo history on disk) and is never in the
    session, in any profile.
- **Trade-off:** a page that uses `C-g` itself (few do; it is no standard text key on
  macOS) no longer gets it in insert state. `I` (passthrough) still gives it every key.
- **Checked live:** `c_g_edits_a_field_in_a_buffer_and_writes_it_back` (textarea with
  `input` and `change` seen by the page, contenteditable, a removed field, a password
  field).

## WV-0043 Links in a buffer of their own: `F` and Command-click

- **Date:** 2026-11-16
- **Decision:** `F` (`web-hint-new-buffer`, `C-c F` in the Emacs layer) labels only the links in view; a label opens that link in a new page buffer of the current workspace, in the page's profile, and the page stays shown, as qutebrowser and Vimium open a background tab. A link clicked with Command does the same (the navigation delegate reports `navigationType == linkActivated` with the Command flag as `Event::Policy { new_buffer }`, and the click's own navigation is cancelled); Command-Shift shows the new buffer, as Safari does. Only `http:` and `https:` targets open; a link's `javascript:` or `file:` target is refused with a message. Link hints now carry up to 4096 characters of the address (200 before), so long URLs open whole.

## WV-0044 PDFs in WebKit's viewer get no cursor of edom's

- **Date:** 2026-11-16
- **Context:** A click on a PDF shown in a page drew a large orange rectangle. WKWebView
  shows a PDF in its own viewer, a plugin: the document is an `embed` of type
  `application/pdf` (`document.contentType` is `application/pdf`), with no text of the
  page. edom's injected script draws its cursor (the orange block of WV-0018)
  where the selection's moving end is; with no text there it fell back to the box of the
  element holding the selection, which for the viewer is the whole page, drawn half as wide
  as it is high.
- **Decision:** the script draws no cursor on a document whose content type is
  `application/pdf`, and on any page uses the element box as the cursor only when it is at
  most 48 pixels high (a line or two); otherwise it draws none. Hints and marks find no text
  there and say "No text in view", as before.
- **Keys on a PDF:** left as they are. `j` and `k` scroll the document, which does not
  scroll: the viewer scrolls itself. Neither the arrow keys edom sends to the view
  (`key_scroll`) nor a trackpad scroll handed to it moved the PDF in a snapshot, and a
  snapshot may not show the viewer's own scrolling, so this could not be checked without
  real input. Insert state (`i`) gives the page the keyboard, and then the viewer's own keys
  (arrows, space, page keys) reach it as typed keys do. Not verified on a real keyboard.
- **Test:** `a_pdf_in_webkits_viewer_gets_no_cursor_of_edoms` (`shell/tests/web.rs`): the
  test server serves a three-page PDF it makes itself (`tiny_pdf`), a selection is put in
  the viewer's document as a click would, and no cursor element appears; the snapshot shows
  the page without the rectangle (before the fix it showed it).

## WV-0045 Command-C, -X, -V, -Y and -A on pages

- **Date:** 2026-11-16
- **Decision:** On web pages, in every state and while the page has the keyboard (the keys are kept in `web/insert`), `s-c` copies (`web-copy`), `s-x` cuts, `s-v` and `s-y` paste (yank, as Emacs names pasting), and `s-a` selects all, by sending the view the Edit menu's actions (`copy:`, `cut:`, `paste:`, `selectAll:`); WebKit acts on the page's selection or its focused field, with the system pasteboard, which edom's kill ring already follows. Cut and paste act on a site, so they are `external`; copy and select all are `local`. Not bound in passthrough (`I`), where the page has every key.

## WV-0046 An extension's own frames are not the home network's (revises SEC-0070)

- **Date:** 2026-11-17
- **Context:** The owner: the password manager is slow filling in fields, and its passkey pop-up does
  not work, in edom; both worked in the plain WebKit host of
  a probe, kept privately. A password manager's in-page interface is frames of its own
  extension (`webkit-extension://<uuid>/content/webui/index.html?type=autofill-dropdown`,
  `...?type=webauthn-get-confirmation`) and images from it, put into the page by its
  content script. The local network rule list (SEC-0070, `webview/src/guard.rs`) matched
  any scheme followed by a host of one label, which is what a UUID host is: on every
  public page WebKit blocked the extension's frames and images as requests to a name on
  the home network. The probe had no such list. Checked with a plain WebKit program
  (outside the tree): the same extension frame in a page at `https://bank.example.com/`
  loads with no rule list, is blocked with the old list and loads with the new one; with
  the page on a local host it loads with either.
- **Decision:** the rules match only URLs whose scheme reaches a network: `http`, `https`,
  `ws`, `wss` (two prefixes, so twice the rules: 88). Extension resources, `blob:`,
  `data:` and `about:` are never matched; what WebKit lets a page load from an extension
  is decided by the manifest's `web_accessible_resources`, as in Safari. Nothing about
  ordinary pages is weakened: every request of theirs to a local host still has one of the
  four schemes.
- **Measured, not changed** (`docs/design/measurements.md`, 2026-11-17): the mirror does not churn
  with an extension that marks every field with `data-*`, moves its dropdown and
  restyles the field on every key (attributes outside `WATCHED` are not observed, and the
  extension's shadow host hangs from the root element, outside the body): 40 keys, no
  patch. Keys typed in a page go to the web view as AppKit events through the key monitor;
  edom does no work per key there (no clipboard pull, no session activity: those run only
  for keys edom handles). The extension's messages cost the same in edom's host as in the
  plain one. With the application in the background (as tests run it) WebKit stops
  answering an extension's messages after about a second, in both hosts alike (a plain host
  with a regular activation policy: 0 of 80 answered); only a host with the `prohibited`
  policy keeps answering. Not a difference of edom's, so the windowed test does not assert
  the answers.
- **Tests:** `a_password_managers_frames_and_passkey_work_on_a_public_page` (a test
  extension modelled on a password manager's scripts: a page script in the page's world answering
  `navigator.credentials.get`, a dropdown frame on focus, a confirmation frame, and a
  confirmation window from `windows.create`; the page is shown as
  `https://login.example/sign-in` by the new script step `html <url> <file>`, which loads
  a file with `loadHTMLString:baseURL:` and fetches nothing). It fails before this change
  ("frame loaded autofill-dropdown" never appears). `typing_with_an_autofill_extension_keeps_the_mirror_quiet`;
  `only_requests_that_go_over_the_network_are_matched` in `guard.rs`.
- **Not verified:** the password manager itself in edom (the owner's account is not used by tests).

## WV-0053 Downloads, and capturing the next PDF a page shows

- **Date:** 2026-11-17
- **Context:** web views had no downloads: a response WebKit cannot show failed to load, and
  an attachment did nothing. `helia-fetch-pdf` (HEL-0013) needs the PDF a paywalled page
  shows once the owner has logged in.
- **Decision:** the navigation delegate answers `decidePolicyForNavigationResponse`: a
  main-frame response WebKit cannot show (`canShowMIMEType` false) or one sent with
  `Content-Disposition: attachment`, and a PDF (`application/pdf`, any frame) while the view
  captures PDFs, become a `WKDownload`; everything else is shown as before. The delegate is
  the download's delegate too: each goes to a file in a directory of its own under
  `$TMPDIR/edom-downloads/`, and `Event::Downloaded` / `Event::DownloadFailed` report it
  (`WebEvent::Downloaded(WebDownload)` in the core). The core offers a download that is a
  PDF (by type, or by name when the type says nothing) to `Editor::web_pdf_arrived` first;
  if nothing waits for one, the file is moved into the downloads directory under a free name
  (`name (2).ext`) and the echo area says "Downloaded ~/Downloads/name". The shell sets that
  directory to `~/Downloads` (`--downloads-dir` for tests); a scripted, measured or timed
  run without the flag keeps nothing, and the file is removed with a message.
- **Capturing:** `Editor::web_capture_pdf(buffer, what, then)` arms a page
  (`WebCommand::CapturePdf { on }` to the host, `WebViews::set_capture_pdf`); the next PDF
  becomes a download, the host disarms itself after one, and `web_pdf_arrived` hands the
  file to `then` once. That function is the single hook for "a PDF arrived for page B", so
  another way of getting a page's PDF can feed the same consumers. `web-save-next-pdf`
  (no key) keeps the next PDF in the downloads directory; run again, it cancels.
- **Requires:** the `WKDownload` and `WKDownloadDelegate` features of `objc2-web-kit` and
  `NSURLResponse` of `objc2-foundation` (features of crates already used; the lock file is
  unchanged), macOS 11.3.
- **Not done:** downloads started by a navigation *action* (`<a download>`, a blob URL),
  progress, cancelling a download, and asking where to save.
- **Test:** `attachments_and_a_captured_pdf_are_downloaded` (`shell/tests/web.rs`): an
  attachment and a captured PDF land in the test's downloads directory and the page stays;
  the PDF after that is shown by WebKit's viewer again.

## WV-0048 Browsing history, and the URL prompt matches as you type

- **Date:** 2026-11-17
- **Context:** The owner asked for fuzzy matching against history when filling in a URL.
  edom kept no history beyond each buffer's back and forward list. The URL prompt
  (`browse-url`, `browse-url-new-buffer`, `o` on pages) read a string with no candidates.
- **Decision: what is recorded.** A page of the `default` profile is recorded when its
  document arrives (the view's `Committed`, or a page edom rendered itself): URL, title
  (when the page has one), first and last visit, number of visits (`core/src/history/`).
  Only `http:` and `https:`; never a page of the `private` profile, a `file:` URL or an
  extension's page. `set-history no` stops recording; what is kept stays until
  `clear-history`.
- **Decision: URLs as the session keeps them (P-10).** The query and the fragment are
  dropped, and so are a user name and password in the URL. The one exception is the search
  engine's result pages (same scheme, host and path as the `set-search-engine` template),
  which keep their query only with `set-history-keep-searches yes`; the default is off, so
  every search is one entry, `https://kagi.com/search`. A query often holds what was
  searched for, a session token or an account number; a history without them still finds
  the page by its path and title.
- **Decision: the file.** `~/Library/Application Support/edom/history`, mode 0600 in the
  0700 directory, one line per page (first visit, last visit, visits, URL, title, tab
  separated; titles lose control characters and stop at 300 characters), most recent first,
  under a version line. It is written whole and atomically (`write_private`: a temporary
  file, then a rename) by a thread of its own (`edom-history`) half a second after the last
  change, never on the editor's thread; the app waits for it when it quits. A file that
  cannot be read, or is of a newer version, is said and never written over. A measured,
  scripted or timed run keeps its history in memory unless given `--history-file`. It is
  read once when the app starts, on the editor's thread, as the bookmarks are.
- **Decision: at most 10,000 pages.** Past that, the pages with the lowest frecency go, a
  twentieth of the limit at a time, never the page just visited. Frecency is
  `10 ln(1 + visits)`, halved for every 30 days since the last visit.
- **Decision: the prompt.** While the URL prompt is open, a thread (`edom-url-match`)
  matches the input against the open page buffers of the workspace (not the one the prompt
  is opened from), the page bookmarks and the history, one candidate per URL (open buffer
  over bookmark over history). Matching is the minibuffer's: words in any order, each a
  substring, word prefixes or an initialism (`component_matches`), against the URL without
  `https://` and `www.` and against the title. A word scores 40 at the start of the URL or
  title, 25 at the start of a word, 15 inside one and 8 as prefixes or an initialism,
  averaged over the words, plus 20 when the URL starts with the whole input; the
  candidate's frecency is added, and a bookmark gets 8 more (about one recent visit). The
  best 200 are shown, annotated with the title and `open`, `bookmark` or `history`.
- **Decision: what was typed comes first.** The first candidate is the input itself,
  annotated with what `parse_location` makes of it (`go to https://…`, `file …`,
  `Search Kagi for …`, `bookmark keyword …`), and it is selected, so `RET` on typed text does
  what it did before. On every key the editor's thread puts the new input first at once
  (read without looking at the file system; the matching thread's result, which does look,
  follows within milliseconds) and keeps the old matches until the new ones arrive. With
  nothing typed nothing is selected, so `RET` says "No URL given" as before. `C-n`, `C-p`
  and the arrows select a candidate; `TAB` puts the selected page's URL (or, while the input
  is selected, the best match's) into the input. An open page is switched to; a bookmark or
  history page is opened as typed URLs are.
- **Decision: private pages.** A prompt opened from a private page shows the history, the
  bookmarks and the open buffers as any other: the history is the owner's own and is only
  read. What the private page then opens is not recorded. Hiding the history there would
  make the private profile harder to use without keeping anything off the disk.
- **Commands.** `browse-history` (a picker over the history alone; `RET` opens, `C-. d`
  forgets the selected page, in the prompt's layer `history-picker`), `history-delete-entry`
  (a URL, the selected page in `browse-history`, or one read in the minibuffer),
  `clear-history` (all, or the pages not visited for N days, after a yes), `set-history`,
  `set-history-keep-searches`. No key outside the history prompt.
- **Alternatives.** Matching on the editor's thread, as static prompts do: 10,000 pages
  cost a few milliseconds a key in a debug build, which is the frame budget; not chosen.
  Keeping full URLs, as browsers do: refused for P-10. An SQLite store, as Firefox's
  `places.sqlite`: a new and heavy dependency for 10,000 lines. Not showing history from a
  private page: see above.
- **Tests:** `core/tests/history.rs` (recording, the private profile, trimming, eviction,
  the commands, the file's mode and atomic writing, the prompt's candidates and ranking, an
  open page switched to, `TAB`, 10,000 pages), unit tests in `core/src/history/`.

## WV-0054 PDFs in a PDF view of edom's, with a cursor and a selection (revises WV-0044)

- **Date:** 2026-11-17
- **Context:** WebKit shows a PDF in a plugin with no text edom can put a cursor in
  (WV-0044). The owner wants to select and copy a PDF's text in visual state, with the
  motions he uses in text, for PDF files and for web pages that are PDFs.
- **Decision:**
  - **The view.** A PDF buffer is shown by PDFKit's `PDFView` over the window, placed,
    clipped and hidden as a web view is (WV-0023): the engine lists it among the web
    surfaces with `pdf` set (`Engine::web_surfaces`, `Editor::native_surfaces`), and the
    host makes the view on `PdfCommand::Open`. It never has the keyboard; every key goes to
    edom. PDFKit is reached by class name with `msg_send!` in `webview/src/mac.rs`, as the
    extension classes are (WV-0040), and linked for two of its notification names. The
    approved `objc2-pdf-kit` was not used: its 0.3 releases need objc2 0.6 and
    objc2-app-kit 0.3, a second copy of the whole objc2 family next to the 0.5 one winit
    brings; there is no release for objc2 0.5. No dependency was added; `objc2-web-kit`
    got the features `WKDownload` and `WKDownloadDelegate` and `objc2-foundation`
    `NSURLResponse`.
  - **The text model is the core's** (`core/src/pdf/`). The host reads each page's text
    (`PDFPage.string`) and the box of every character (`characterBoundsAtIndex:`, by UTF-16
    unit; the core counts characters), a few pages per pump within 12 ms, with the page's
    links and the document's outline. The core makes lines (a line break, a character
    outside the line's height, or a jump far left), words, and paragraphs: after a blank
    line, after a gap taller than the page's usual gap plus 0.6 of a line, at a change of
    type size, at an indented first line under a line at the column's edge, or under a
    short line ending a sentence. The motions, visual state (by characters, lines, or a
    rectangle of characters whose centres lie between the two ends' places across), `y`,
    search (case ignored unless there is a capital; lines joined by a space) and links all
    run there, so `core/tests/pdf.rs` tests them with pages made by hand.
  - **Showing.** The cursor, the selection and the matches are `PDFView`'s highlighted
    selections in the theme's `cursor`, `selection` and `match` colours: no overlay to keep
    in step with scrolling and zoom. The view scrolls as little as shows the cursor. `j`/`k`
    go by lines in reading order, keeping the place across. Scrolling with the trackpad
    brings the cursor into view, as Emacs's point (but not in visual state). A click puts
    the cursor there; a drag selects, and that selection becomes edom's, in visual state.
  - **Zoom** starts fitted to the width; `+`/`-` step through 25 to 400 %, `=` fits again.
    `S` toggles continuous and one page at a time. The mode line shows the page in view
    and the count (`12/48`) where a text buffer shows line and column, and the zoom.
  - **Midnight mode** inverts the view's content with its hues turned half round
    (`CIColorInvert` and `CIHueAdjust` as content filters of the view's container). It
    follows the theme (on with a dark one) until `pdf-view-midnight-mode` (`g m`) sets it;
    with a prefix argument it follows the theme again.
  - **Opening.** Visiting a path that ends in `.pdf` makes a PDF buffer (`find-file`,
    dired, bookmarks, the command line, anything that visits). The buffer visits no file:
    nothing can save text over the PDF; `:w FILE` and `pdf-save-as` copy the file.
  - **Pages that are PDFs.** A main-frame response of type `application/pdf` (or
    `application/x-pdf`, or a binary type for a path ending in `.pdf`) is turned into a
    `WKDownload` by the navigation delegate, so it is fetched by the view's own data store
    with the page's cookies and credentials, and the view stays on the page it showed. It
    is written to `$TMPDIR/edom-pdf-<pid>/` (0700; the file is set to 0600), which the
    shell removes when it ends. A PDF buffer takes the page's place in every window that
    showed it; `C-o` (and `M-<left>`) kills the PDF buffer and shows the page again; a
    page whose first navigation was the PDF is killed. The file is removed with the
    buffer, in every profile, so a private page's PDF lasts as long as its buffer.
  - **The hook point** for capturing such a PDF (a helia entry's PDF):
    `Editor::on_next_pdf(page, hook)` registers a one-shot hook for the next PDF of page
    buffer `page`. `Editor::pdf_arrived` calls it before any buffer is made with a
    `PdfArrival { page, url, path, profile }`; the hook may copy `path` and answers
    `PdfArrivalOutcome::Show` (shown as usual) or `Taken` (no buffer; the file is
    removed). `Editor::pdf_hook_waiting(page)` says whether one waits.
  - **Links** (P-07): a link to a place in the document moves the cursor and the view; a
    web address opens in a new page buffer of the profile the PDF came from, after the
    link check (asked about when the text under the link names another host); a `file:`
    link is always asked about; other schemes are refused. A click on a link reaches the
    view's delegate, which tells edom instead of letting PDFKit open it. PDFKit runs no
    JavaScript of a PDF.
  - **Keys** are in `docs/notes/owner-keys.md`. `H` and `L`, back and forward on pages, are the lines
    in view here, as in Vim; back is `C-o`.
- **Web pages too:** `{` and `}` in `web/normal` (unbound there before; evil's motions
  moved point in the hidden mirror) move the page's cursor by block-level text elements
  (`p`, `li`, headings, `pre`, `blockquote`, `td`, `th`, `dd`, `dt`, ...) in document
  order, hidden and empty ones passed over, a `p` inside an `li` taken as one, and
  scroll it into view; without a cursor in view they start from the top of the view. In
  `web/visual` they move the selection's end by the same elements (`}` to the
  paragraph's end) (`__edom.paragraph` in `edom.js`).
- **Not done:** sentence motions; `y` as an operator in normal state (`y w`); an
  extraction time measurement on a long PDF; a page's text arrives a few pages at a time,
  so `G` right after opening a long PDF goes to the last page read so far.
- **Tests:** `core/tests/pdf.rs` and the unit tests of `core/src/pdf/text.rs` and
  `webview/src/pdf.rs`. Windowed, not run here (the owner runs them):
  `a_pdf_from_a_page_opens_in_a_pdf_buffer_with_a_cursor`, `a_pdf_file_opens_in_a_pdf_buffer`
  (replacing `a_pdf_in_webkits_viewer_gets_no_cursor_of_edoms`) and
  `paragraphs_move_a_pages_cursor` in `shell/tests/web.rs`.

## WV-0055 Bookmarks synced with floccus over WebDAV

- **Date:** 2026-11-17
- **Context:** The owner uses edom as his only desktop browser and floccus's app on the
  iPad and iPhone; floccus keeps one XBEL file on a WebDAV server (for example hacdias/webdav
  behind `tailscale serve`, basic auth). Bookmarks only, no history. edom's bookmarks
  are flat (decision 0034); floccus's have folders.
- **Decision (`core/src/bookmarks/sync/`, a module with a narrow interface so that it can
  move into a package):**
  - **Settings from Lisp:** `(set-bookmark-sync URL #:user U #:file F #:folder "A/B"
    #:interval MINUTES #:encrypted #t)`; off until set, `#f` turns it off. A URL ending
    in `/` names a folder holding `bookmarks.xbel` and `#:file` a file below it
    (floccus's "bookmark file path"); otherwise the URL is the file. `https:` only, or
    `http:` to 127.0.0.1 (tests); no query, fragment or user name in it.
  - **When:** on a thread of its own (`edom-bookmark-sync`), one per configuration: at
    once when set (at start, from the init file), 5 s after the last change here
    (debounced), every interval (15 min), and on `M-x bookmarks-sync`, which says how it
    went. After another device's lock, again in a minute.
  - **The format matched** (read from floccus's source, `adapters/WebDav.ts`,
    `serializers/Xbel.ts`, `Crypto.ts`, `serializers/DerivedIds.ts`, `CacheTree.ts`;
    MPL-2.0, read, not copied): `<?xml version="1.0" encoding="UTF-8"?>` (floccus
    requires it), floccus's DOCTYPE line, `<xbel version="1.0">`, then `<!--- highestId
    :N: for Floccus bookmark sync browser extension -->` (floccus reads the first line
    holding `<!--- highestId :` and the number between its first and last colon), then
    `<bookmark href id><title>` and `<folder id><title>...</folder>`, nested; titles
    trimmed; `&<>"'` as entities. Everything else floccus drops when it writes, and so
    does edom. Ids are integers (negative ones are floccus's derived ids for items
    without); a new id is above every id in the file and the comment, and the comment is
    written back as the highest. Web bookmarks without an id are given one, written only
    with a change.
  - **The lock** is floccus's: a plain file `<file>.lock`. `GET` it: 404 is free; 200 is
    another device's unless its `Last-Modified` is 15 minutes old or more (then taken
    over). `PUT` it as `text/html` with floccus's body (423 or 409 there is a lock too);
    `DELETE` it when done, after a failure too. No `LOCK` method, no `PROPFIND`. A sync
    first `GET`s the file without the lock; if its SHA-256 and edom's bookmarks are what
    the last sync left, that is all (one request an interval). Otherwise: lock, `GET`
    again, merge, `PUT` the file only if it changed (`application/xml`, or
    `application/json` encrypted), unlock. Redirects are not followed (floccus's default).
    401 and 403 are said as a refused password.
  - **Encryption, exactly floccus's:** PBKDF2-HMAC-SHA-256, 250,000 iterations, over the
    UTF-8 passphrase and the UTF-8 bytes of the salt *string*; AES-256-GCM with a 16-byte
    IV and a 128-bit tag, no associated data; base64(IV || ciphertext || tag). Written as
    `{"ciphertext":"...","salt":"<64 random bytes in hex>"}`; the older form (the base64
    alone, salted with the file's name) is read. With a passphrase a plain file is read
    (floccus reads one too) and written back encrypted. Without `#:encrypted` an
    encrypted file is refused with what to do. Checked against vectors made with
    WebCrypto in node 24 (`crypt.rs`): edom opens them and seals the same bytes from the
    same inputs.
  - **Flat here, folders there:** edom shows every `http(s):` bookmark of the file, named
    by its title (or its URL), made unique as imports do (`name<2>`). Bookmarks added
    here go to the root, or to `#:folder` (made if it is not there). edom changes a
    bookmark where it is, deletes only bookmarks, never deletes, renames or moves a
    folder, and never shows or touches `javascript:`, `place:`, `file:`, `data:` and
    other bookmarks (said at the first sync). Synced from here: page bookmarks with
    `http(s):` URLs not set on a private page; file bookmarks, private ones and keywords
    stay here.
  - **Merge:** three-way, against the base in `bookmark-sync-state` beside the bookmark
    file (JSON, 0600, written atomically: per bookmark its id there, its name here, its
    URL and title there; the file's SHA-256). Here, bookmarks pair with the base by name,
    then by URL (a rename); there, by id, then by URL (a file rewritten without ids). Adds
    and deletes carry over both ways, and so does an edit on one side; edited on both,
    the server's wins and *Messages* says what edom had; deleted on one side and edited on
    the other, the edit wins (put back, said). New on both sides with the same URL is one
    bookmark under the server's title. The changes come back to the editor's thread as
    operations applied to the bookmarks as they are then; one that no longer fits is left
    to the next sync. The first sync appends what came from the server; later ones put
    it first.
  - **Network** only through `NetAccess::exchange_as` (a new `Exchange` with a method,
    headers and a body, no redirects; `RealNet` through ureq) for the principal
    `NetPrincipal::CoreOrigin { "bookmark sync", url }` (SEC-0078).
  - **Secrets:** SEC-0078.
  - **Hostile files** (`xbel.rs`): over 16 MB, a DOCTYPE with an internal subset, any
    `<!ENTITY`, an undefined entity, more than 2,000,000 nodes, folders deeper than 64,
    not well-formed, or not `<xbel>`: refused, said, nothing changed on either side.
- **Alternatives:** WebDAV `LOCK` (floccus does not use it, so its clients would not see
  it); a `PUT` to `.temp` and a `MOVE`, as floccus's browser build does (its app `PUT`s
  directly, and hacdias/webdav writes a `PUT` whole); folders as name prefixes here
  (decision 0034 says flat); ring for AES-GCM (its AEAD takes 12-byte nonces only, and
  floccus's IV is 16 bytes), hence `aes-gcm` (RustCrypto, a new dependency).
- **Not verified with a real floccus client** (none here): that floccus's app takes the
  file edom wrote as its own (format and lock as read from its source, the crypto
  checked with WebCrypto); what it does with the ids edom gives to id-less items.
- **Tests:** `core/tests/bookmark_sync.rs` (a WebDAV server of the test's on 127.0.0.1
  that answers as hacdias/webdav does: first sync both ways, the merge cases, edited on
  both sides, folders kept, the encrypted file both ways, a lock and a stale one,
  hostile files and other schemes, `http:` refused, the password prompt, nothing on the
  input thread, a change synced by itself); unit tests in `core/src/bookmarks/sync/` and
  `core/src/net.rs`; `lisp/control/tests/control-test.rkt`.

## WV-0056 Sharing with the system's share picker and AirDrop

- **Date:** 2026-11-17
- **Context:** The owner wants to send what he is looking at in edom to his iPad and
  iPhone: a page's address, a PDF (the file itself), a file. macOS's share picker
  (`NSSharingServicePicker`) offers AirDrop, Messages, Mail, Notes and the rest.
- **Decision:**
  - **Commands** (`core/src/share.rs`): `share` opens the picker, `share-airdrop` goes
    straight to AirDrop (`NSSharingServiceNameSendViaAirDrop`). No core key; the owner's
    `keys.rkt` binds `SPC o s` and `SPC o a`. Both are `external`: what they send
    leaves the machine. A Lisp command of a weaker class may not `run-command` them
    (`Effect::permits`); the confirmation protocol.md asks of macros and agents is the
    system's own window, since nothing is sent until the owner picks a service or an
    AirDrop device there. No grant is needed: the core makes no connection and runs no
    program (P-16, P-17 do not apply); the owner's key is the principal.
  - **What is shared** (`Editor::share_item`, in this order): a PDF buffer's file (a file
    of the owner's as itself; a PDF from the web under the name WebKit suggested, which
    the host's download kept after its `<n>-` prefix, else the URL's last segment
    decoded, `.pdf` added, never `/`, `:`, a leading dot or more than 200 bytes); a page's
    address (`http:` and `https:` only; others are said) as an `NSURL`, its title as the
    subject (Mail's); the file a buffer visits, as saved (unsaved changes are said, a
    file not yet on disk is refused). Anything else: "Nothing to share in NAME: only a
    web page, a PDF or a buffer visiting a file can be shared".
  - **Host interface**: the core queues `ShareRequest`s (`take_share_requests`) and the
    host reports `share_finished(id, Shared{service} | Failed | Cancelled)`, said in the
    echo area ("Shared a paper.pdf with AirDrop"). Without `set_share_host(true)` (the
    shell sets it with its web host) the commands say sharing needs edom's macOS window.
    The engine adds the anchor: edom's cursor in the selected window, or the top middle of
    a page's or PDF's window, or the frame's middle; the picker opens below it.
  - **Staging** (`shell/src/share.rs`): a file shared under a name not its own is copied
    to `$TMPDIR/edom-share-<pid>/<id>/<name>` (directories 0700, the copy 0600), so the
    iPad sees `a paper.pdf`, not `7-a paper.pdf`. The copy goes two minutes after the
    share ends (a service may still read it when it says it is done) and the directory
    when the shell ends.
  - **AppKit** (`webview/src/mac.rs`, `WebViews::share`): the picker and the service are
    reached by class name with `msg_send!`, as PDFKit is (WV-0054); the `objc2-app-kit`
    feature `NSSharingService` would give typed bindings but is not enabled (no new
    feature or crate was added). One delegate per share serves the picker
    (`delegateForSharingService:`, `didChooseSharingService:` with nil for a picker
    closed empty) and the service (`didShareItems:`, `didFailToShareItems:error:` with
    `NSUserCancelledError` taken as cancelled, `sourceWindowForShareItems:` the edom
    window); it reports `Event::Share` once. AirDrop's `canPerformWithItems:` is asked
    first, so AirDrop off is said at once.
- **Alternatives:** a share sink trait in the core called inside the command (the
  AppKit objects live on the main thread in the shell, and every other host service is a
  queue); symlinks for the readable name (a receiver may resolve the link to its target's
  name); removing the copy as soon as the service reports done (not known to be safe for
  AirDrop); dired's file at point (not asked for).
- **Not verified:** the real picker and AirDrop (no windowed run, the owner is using the
  machine): that the popover shows where the anchor says, that AirDrop's sheet comes up
  over the edom window, that the received file keeps its name, and whether
  `didShareItems:` comes after AirDrop has read the file.
- **Tests:** `core/tests/share.rs` (the test is the host: URL and title, a PDF file, a
  PDF from the web under a readable name, a visited file, unsaved and unsaved-to-disk,
  refusals, no host, the end messages, the effect class); `shell/src/share.rs` (copies,
  modes, removal). Windowed, not run here: `share_opens_the_picker_for_a_page_and_a_pdf`
  in `shell/tests/web.rs` (`print shares`).

## WV-0057 edom as the default web browser: links and files from other applications

- **Date:** 2026-11-17
- **Context:** The owner wants edom as his default web browser on macOS, and files
  opened with edom from the Finder (or dropped on its Dock icon) to open in it. Decision
  0036 left macOS's open-URL and open-document Apple events unhandled.
- **Decision:**
  - **Info.plist** (`scripts/make-app.sh`, `open_with_plist`): `CFBundleURLTypes` with
    one entry, role Viewer, schemes `http` and `https`; `CFBundleDocumentTypes`: HTML
    (`public.html`, `public.xhtml`, Viewer, rank Default), PDF (`com.adobe.pdf`, Viewer,
    Alternate) and text (`public.plain-text`, `public.source-code`, Editor, Alternate:
    offered under Open With, never taking a type another application has). LaunchServices
    lists an application under System Settings, Desktop & Dock, Default web browser when
    it claims `http` and `https` (and `public.html`, which it ties to them: the browser
    chosen there gets all three). `public.url` is not declared: `.webloc` files conform to
    it and would open as text. `scripts/check-app.sh` checks the keys.
  - **Receiving** (`webview/src/open.rs`, the glue in `webview/src/mac.rs`): winit 0.30
    owns the application delegate and implements neither `application:openURLs:` nor
    `application:openFiles:`, and has no API for them. So edom installs
    `NSAppleEventManager` handlers for `GURL` (`kInternetEventClass`/`kAEGetURL`) and
    `odoc` (`kCoreEventClass`/`kAEOpenDocuments`) itself, from an observer of
    `NSApplicationWillFinishLaunchingNotification` added before winit's event loop runs:
    after AppKit installs its own `odoc` handler and before it dispatches the event that
    launched the application, as Apple advises. (Already launched: installed at once.)
    `GURL` gives the direct object's string (at most 64 KiB); `odoc` the direct object's
    list of file references (at most 1024), each as `fileURLValue`, kept if a `file:`
    URL with an absolute path. Each event becomes an `OpenRequest { urls, files }` on a
    queue (at most 1024 kept) and wakes the loop (`Wake::Open`). No new crate or feature:
    the classes are reached by name with `msg_send!`.
  - **Cold start:** the queue is read only once the window exists and the session is
    restored (`App::deliver_open_requests`, `open_ready`), so the link that launched edom
    opens after the session's pages, in front. While running: on the wake, and after
    every turn of the editor (for what waited under a prompt).
  - **Routing** (`core/src/system_open.rs`, `Editor::open_from_system`): URLs open as
    `browse_in_new_buffer(url, DEFAULT_PROFILE)` and are shown; files as `find-file` opens
    them (a PDF in a PDF buffer, WV-0054; a directory in dired). The window comes forward
    as for another launch (`take_raise_request`, decision 0036). The security rules are
    SEC-0079: http(s) only, a burst asked about once, nothing opened under a prompt.
  - **One edom.** LaunchServices sends a link or file to the running copy of the bundle
    rather than launching it again, so with edom.app running every link goes to it. A
    second process is only launched when no copy of the bundle runs; if then another
    edom holds the instance lock (a build from the checkout, not known to LaunchServices
    as the browser), the launched bundle hands its (empty) arguments over and exits before
    its event loop runs, and the link is lost: the running one comes forward without it.
    Not fixed: the event can only be read once the application runs, which is after the
    lock is decided. The owner runs the bundle.
- **Alternatives:** subclassing or replacing winit's delegate (winit checks its class;
  fragile across winit versions); adding `application:openURLs:` to winit's delegate class
  at run time with `class_addMethod` (patches another crate's class); installing the
  handlers before `finishLaunching` (AppKit's `odoc` handler would replace ours);
  `LSSetDefaultHandlerForURLScheme` from edom (setting the default is the owner's choice,
  in System Settings; macOS asks to confirm anyway).
- **Not verified:** the real events: no windowed run, no `lsregister` and no default
  browser change were made here. That System Settings lists edom; that a link from Mail
  opens on a cold start and while running; that a file dropped on the Dock icon opens.
- **Tests:** `core/tests/system_open.rs` (pages shown in the default profile, refusals,
  files and PDFs, bursts answered yes, no and dismissed, the time window, a prompt open);
  `shell/src/system_open.rs` (delivery from a fake event source); `webview/src/open.rs`
  (the queue, its limit, the waker); `scripts/check-app.sh` (the plist). Windowed and
  ignored, not run: `shell/tests/system_open.rs` sends real `GURL` and `odoc` events with
  `osascript` to a scripted shell by pid.

## WV-0058 The windowed tests never show a window

- **Date:** 2026-11-17
- **Context:** The windowed tests (`just test-web`, the `#[ignore]` tests in
  `shell/tests/`) started real `edom-shell` windows on the owner's screen. He works with
  the AeroSpace tiling window manager, which tiled every new window and rearranged his
  layout while the tests ran. `--no-activate` kept the keyboard but not the window off
  the screen.
- **Decision:**
  - **Invisible mode.** `EDOM_TEST_INVISIBLE=1` or `--invisible-window` makes the shell
    create its window with winit's `with_visible(false)`: the `NSWindow` exists, has its
    content view, its Metal layer and the web views, but is never ordered in, so the
    window server has it off the screen and the accessibility API lists no window for a
    window manager to tile. The event loop gets the activation policy `Prohibited`: no
    Dock icon, no place in Cmd-Tab or Mission Control, and the application can never
    become active, so no `NSWorkspace` activation is posted. `activate` is off; the
    `activate` script step fails in this mode (making the window key would order it in),
    and a second launch's request does not raise the window. Public API only.
  - **What still works.** Frames are drawn and presented to the hidden window's surface
    (wgpu returns textures; frames count), the layout places web views, WKWebView loads
    pages and runs scripts, `takeSnapshot` gives real pictures, PDFKit views work, and
    script keys go through the same path as before (`Engine::key`, not AppKit). Pages see
    `document.visibilityState` `hidden` and `document.hasFocus()` false; no test depends on
    either. The share picker, shown relative to a view of a hidden window, does not
    appear; the share is still started and staged, which is what its test checks.
  - **The watch.** `shell/tests/support/mod.rs` sets the variable on every shell the
    windowed tests start and watches each from a thread every 10 ms: the window server's
    list of the shell's windows (`CGWindowListCopyWindowInfo`, through
    `edom_webview::windows_of_process`) and its `NSRunningApplication`
    (`edom_webview::application_state`). A window with `kCGWindowIsOnscreen`, an active
    application, or a policy other than prohibited once a window exists kills the shell
    at once and fails the test. Neither call needs a permission. The ignored test
    `the_invisibility_watch_sees_windows_on_the_screen` checks that the watch does see an
    on-screen window (the window server's own) and an inactive application (the Dock).
  - **Exception.** `real_key_presses_reach_edom_first_and_the_page_in_insert_state`
    (`just test-web-keys`) posts real key presses, which need a key window: it passes
    `--visible` to the harness and is not watched.
  - **Script runner.** `eval` and `print` steps no longer run in the same pass as the steps
    before them: they wait for the next pass, after the host has obeyed what the earlier
    steps asked of the views. Before, `key }` then `eval` read the page before the key's
    own evaluation ran, and `command share` then `print shares` reported before the share
    started, and `print pdf` then `expect placed` looked before the views were placed.
    Three tests merged today had never been run and failed on this.
- **Cost:** a page in a hidden window gets few rendering updates. WebKit's animated
  scroll of a held arrow key (`text_is_selected_with_the_keyboard_and_keys_scroll_the_page`,
  "j held for 0.7 s scrolled 0") failed in 3 of 5 invisible runs; it was already flaky.
- **Alternatives:** A window ordered in but off the screen, or at alpha 0 with
  `ignoresMouseEvents`: the window server still counts it as on screen and window
  managers still see and tile it. The `Accessory` policy: no Dock icon, but the
  application can still activate. WebKit's private occlusion switch
  (`_windowOcclusionDetectionEnabled`): private API, and not needed.

## WV-0059 Site data kept between runs for `default`, sealed at rest (revises WV-0024)

- **Date:** 2026-11-17
- **Context:** Since WV-0024 every profile's store is in memory and only cookies survive a
  restart (edom's sealed jar). The owner lost his game.example settings and login, which the
  site keeps in local storage. He chose: keep site data across restarts for the `default`
  profile, encrypted at rest, per profile; `private` stays in memory.
- **What WebKit offers (checked with a probe, a plain WebKit program outside the tree,
  macOS 27.0.1, run with `CFFIXED_USER_HOME` pointing at a scratch directory):**
  - The only public persistent stores are `defaultDataStore` (one per application,
    shared) and `dataStoreForIdentifier:` (macOS 14; one per UUID). Their location cannot
    be chosen with public API: `_WKWebsiteDataStoreConfiguration` (directories,
    `cookieStorageFile`, ...) is SPI. `removeDataStoreForIdentifier:` and
    `allDataStoreIdentifiers` exist, nothing to move one.
  - A store made with `dataStoreForIdentifier:` keeps **everything** in one directory,
    `<Library>/WebKit/<bundle identifier, or the process's name>/WebsiteDataStore/<uuid in
    lower case>/`: `Origins/<salted hash>/<salted hash>/{LocalStorage,IndexedDB,CacheStorage}`
    (SQLite with `-wal` and `-shm`, IndexedDB blobs as files), `Origins/salt`,
    `Cookies/Cookies.binarycookies`, `NetworkCache/Version 17/`, `HSTS`,
    `AlternativeServices`, `ResourceLoadStatistics/observations.db`, `EnhancedSecurity`,
    `MediaKeys`, salts. Nothing under `~/Library/Caches` or `~/Library/HTTPStorages`.
    Directories are made 0755 and most files 0644 (salts and blobs 0600). The Library is
    `NSFileManager`'s, so it follows `CFFIXED_USER_HOME`.
  - Copying that directory away, removing it, and putting it back without `Cookies/` and
    `NetworkCache/` brings back local storage, Cache Storage and IndexedDB in a new
    process (read back by the probe); the cookie is gone, as expected.
  - Timing: a `localStorage.setItem` reached the disk (the `-wal`) about 130 ms later. In
    two runs nothing in the directory changed after the process exited (mtimes compared
    four seconds later), and the `-wal` files stay as they are.
- **Options:**
  - **(a) A persistent store per kept profile, sealed into an archive when edom quits.**
    The store is WebKit's own, so every kind of site data works as in Safari. While edom
    runs its files are plain in WebKit's directory; at quit edom seals the directory into
    one encrypted archive beside the cookie jar and removes it; at start it opens the
    archive back into place before the store exists. Measured (release build, M1 Pro, a
    loaded machine, `measure_fifty_megabytes`): a store of 56 files and 52 MB seals in
    50 to 70 ms and opens in 80 to 135 ms; with 300 more small files (100 sites with local
    storage) 115 to 195 ms and 170 to 200 ms. Opening flushes each restored file
    (`F_FULLFSYNC`), on eight threads: one at a time it took 330 ms for the 56 files.
    The archive is the plain size plus 32 bytes a megabyte. All in safe Rust with `ring`.
  - **(b) An encrypted APFS sparse bundle mounted over the store's directory**, its
    password a Keychain secret. Measured with `hdiutil` on this machine (a 2 GB sparse
    bundle, AES-256): create 1.1 s; attach 0.41 to 0.65 s; detach 0.17 to 0.68 s; the 51 MB
    store took 78 MB of image. **A detach is refused while any file on it is open**
    (`Resource busy`, exit 16, checked with a process holding a file), and WebKit's
    network process keeps the SQLite files open until after edom has exited; so the
    detach has to be forced (losing what is not yet written) or done by a helper process
    after edom ends. A crash leaves it mounted, readable as plain files, until something
    detaches it. The password goes to `hdiutil` over a pipe. On macOS 27 every `hdiutil`
    verb used prints a deprecation warning (`diskutil image` instead). Mounted, the
    volume is readable by every process of the owner, as (a)'s plain files are; it also
    shows in `mount`, needs `-nobrowse` to stay out of Finder, and Spotlight must be kept
    off it. Its advantage: nothing is ever plain on the disk itself, and an image left
    mounted by a crash is still encrypted once the machine restarts.
  - **(c) Keep the stores in memory and save site data through page scripts** (read each
    origin's local storage and IndexedDB at quit, write them back at load): IndexedDB
    blobs, Cache Storage, service workers and HSTS cannot be captured faithfully, and
    pages would run edom's script with the owner's data at every load. Rejected.
  - **(d) A plain persistent store**, as Chrome and Firefox keep local storage. Refused
    by the owner (encrypted at rest).
- **Decision:** (a), for `default` only (`SITE_DATA_PROFILES` in `shell/src/cookies.rs`;
  `private` is excluded by name and by test). (b) costs more at every start and quit,
  needs a helper to detach after edom, and protects nothing more while edom runs; its gain
  (nothing plain after a crash) is had in (a) at the next start, and the window between
  is accepted (below).
  - **The store.** `default`'s store is `dataStoreForIdentifier:` with a UUID derived from
    the cookie key, the profile and the web directory (`sitedata::store_id`, HMAC under a
    key of its own), so a test with its own key or directory never meets the owner's
    files. `WebViews::persist_profile` must come before the store exists; the views, the
    profile's extension controller (whose default store it is, WV-0037: a password manager's
    content scripts keep working, as both use the one store), the cookie store and the
    site data listing all use it. While the key is read (the Keychain may ask), the shell
    makes no view, extension controller or site data request for `default`
    (`Held` in `shell/src/web.rs`); later commands about the same page, and extension
    commands after a held one, wait with them, in order. `private` pages are not held.
  - **The archive** (`webview/src/sitedata.rs`): `<web dir>/default/site-data.sealed`,
    0600. A header (`edom-site`, version 1, a generation, a 32-byte salt) and the plain
    stream in 1 MiB segments, each AES-256-GCM (the STREAM construction: the nonce is the
    segment's number and a last-segment flag; the additional data is the header and the
    profile). The archive's key is HMAC-SHA-256 of a label and the salt under a key
    derived from the cookie key for this purpose alone (`edom site data key 1`), so no
    nonce is ever reused across archives. A moved, dropped, repeated or changed segment,
    an archive cut short (also at a segment boundary), another key, or another profile's
    archive does not open; the generation is kept with the key, as the jars' is
    (SEC-0065), so an older archive put back is refused. The plain stream lists
    directories and files (relative paths checked: no `..`, no absolute paths, no links
    followed or archived); it is restored with modes 0700 and 0600.
  - **Not archived:** `Cookies/` (edom's jar stays the only source of cookies, WV-0024:
    at start they are put into the persistent store from the jar, as before) and
    `NetworkCache/` (the HTTP cache; pages load cold after a restart, as before, and the
    archive stays small). Both are plain on disk while edom runs and removed at quit.
  - **At start** (the key thread, before any `default` view): remove a half-restored copy
    of an earlier start and any archive a quit did not finish; then, if the sealed note
    `site-data.live` (tagged with the key, `Vault::seal_file`, and naming the live
    directory) is there and so is the live directory, the last run did not quit cleanly:
    the live directory is the newest copy, so it is sealed into the archive now and used
    as it is ("re-sealed"); a live directory without a valid note (written after a seal,
    or put there) is removed and said. Otherwise the archive is opened into a staging
    directory beside the live one, every file flushed, the note written, and the staging
    directory renamed into place. An archive that does not open is renamed
    `site-data.sealed.bad` (or `.bad.1`, ... : an earlier one is never overwritten), said
    in the echo area, and the profile starts empty. The live directory is excluded from
    Time Machine (`NSURLIsExcludedFromBackupKey`) and its parents made 0700.
  - **At quit** (after the cookies are saved): on a thread, the live directory is sealed
    into a new archive (listed before and after; if WebKit changed a file meanwhile, done
    again, three times at most, and an archive still made from changing files is said on
    standard error), the archive renamed into place, then the live directory and the note
    removed. Quitting waits up to 20 s for it; if that is not enough, or sealing fails,
    the plain files and the note stay and the next start seals them. A profile set not
    saved (`web-set-profile-saved default no`) has its live directory, archive and note
    removed instead. No periodic sealing while edom runs: a copy of SQLite files taken
    while WebKit writes them may not be consistent, and the plain files are on disk
    anyway while edom runs; a crash is handled by the next start.
  - **Which runs:** the owner's plain run, and a run given `--web-keep-site-data` with a
    web directory and a key of its own (`WebData::site_data`). Any other run (scripted,
    measured, the Web Inspector, `--web-ephemeral`, no web directory, a refused key, a
    macOS without `dataStoreForIdentifier:`) keeps `default` in memory as before.
  - **The listing** says `default (cookies and site data saved, encrypted)` when the run
    keeps it (`Editor::set_web_site_data_kept`).
- **Stored where, and in what form:**

  | What | While edom runs | At rest (edom not running) |
  |---|---|---|
  | `default` cookies | WebKit's network process; and a plain `Cookies.binarycookies` (0644) in the live directory | the sealed jar only (WV-0024, unchanged) |
  | `default` local storage, IndexedDB, Cache Storage, service workers, HSTS, ITP | plain files in the live directory (0700 directory, files as WebKit makes them) | `site-data.sealed`, AES-256-GCM |
  | `default` HTTP cache | plain files in the live directory | removed at quit |
  | `private` everything | memory | nothing |
  | the note `site-data.live` | plain, tagged with the key | removed at a clean quit |
  | after a crash | as while running | as while running, until the next start re-seals |

- **Threat model change (SEC-0080):** before, a process of the owner's that reads files
  got nothing of a site's data at any time. Now, while edom runs (and after a crash until
  the next start), it can read `default`'s site data and its cookies in plain from
  `~/Library/WebKit/<id>/WebsiteDataStore/<uuid>/`; such a process can as well read the
  pages through the owner's Lisp or init file (SEC-0062 4), but reading a file needs no
  more than a `cat`. At rest the protection is as the jars': AES-256-GCM under a key only
  the Keychain releases, authenticated, rollback refused. A process that writes can plant
  data in the live directory while edom runs (it is used) but not between runs (a live
  directory without a valid note is removed).
- **Migration:** the first run with this change starts `default`'s store empty (its
  cookies still come from the jar); nothing of the in-memory stores of earlier runs
  exists to carry over. Local storage set from then on survives.
- **Alternatives not taken:** the default persistent store (`defaultDataStore`): one per
  application identity, so a test run of the same binary would share the owner's, and it
  is where the plain stores of WV-0027 were; `tmutil addexclusion` (a process; the
  resource key sets the same sticky attribute).
- **Tests:** `webview/src/sitedata.rs`: a first run starts empty and marks the live
  directory; a round trip of a store shaped as the probe's, more than two segments long,
  restoring everything but `Cookies/` and `NetworkCache/`, with nothing of it readable in
  the archive and no plain file left; an empty store and one ending on a segment
  boundary; eight ways of changing the archive (a flipped bit, a flipped tag, cut short,
  cut at a segment, another salt, another generation, swapped segments, not an archive)
  each refused, kept aside byte for byte, the profile empty and nothing half-restored,
  a second refusal not overwriting the first; another key or another profile's archive;
  an older archive put back; a crashed run's live directory re-sealed and kept, with a
  half-restored copy removed; a live directory without the note (or with an untagged
  one) removed; a profile not saved loses it all; store ids; paths that leave the
  directory. `shell`: `only_the_default_profile_keeps_site_data`,
  `site_data_is_kept_by_the_plain_run_and_by_a_script_that_asks`; `core/tests/web_profile.rs`
  (the listing's flag). Every test uses a temporary directory and a key in memory; none
  touches the Keychain, the jars or Application Support. Windowed, ignored and **not run**:
  `site_data_is_kept_sealed_between_runs` in `shell/tests/web.rs` (local storage set on
  `https://game.example/` in `default` and in `private`, quit, the archive checked and no
  store left in plain under the test's own `CFFIXED_USER_HOME`, a second run reads
  `default`'s back and `private`'s empty).
- **Not verified:** the real app: that WebKit in edom uses the directory edom computes
  (the probe's rule; a different directory would leave the data unsealed, and the quit
  seals nothing), the hold of `default`'s views while the Keychain asks, the password manager with the
  persistent store, and game.example itself. The probe ran in a scratch home only; nothing was
  written under the owner's Library.

## WV-0060 A PDF character's box comes from a selection of it

- **Date:** 2026-11-17
- **Context:** In `a_pdf_from_a_page_opens_in_a_pdf_buffer_with_a_cursor`, `}` went to the
  first paragraph's last period instead of the second paragraph's start, and `v } y`
  copied ".\nSecond paragraph starts he". The motions were right; the boxes were not.
  `PDFPage`'s `string` has a line break between lines (`numberOfCharacters` counts them:
  99 for 99 UTF-16 units), and `selectionForRange:` is placed by that index, but
  `characterBoundsAtIndex:` leaves the line breaks out: index 23 (the first break) gives
  the box of "E", index 24 that of "p", and each line on is one character further off.
  `make_lines` then split lines at the wrong characters ("theta" | "." | "Second ...
  he" | "re"), and paragraphs with them. Its boxes are also the ink's: a space has no
  height and a period is a point tall, so a line's height changes with its descenders
  (11.3 pt against 8.9 pt here), which the paragraph rule reads as a change of type size.
- **Decision:** `pdf_read_page` takes each character's box from `selectionForRange:` of
  that character and `boundsForPage:`: placed by `string`'s index, as the highlights
  already are, and the advance box at the type's full height. Line breaks still get no
  box. A headless test (`paragraphs_of_pdfkit_text`, `core/src/pdf/text.rs`) runs the
  lines, paragraphs and motions over the text and boxes captured from PDFKit for the
  test's PDF (`core/src/pdf/testdata/pdfkit-paras.txt`).
- **Cost:** in a debug build on the test's pages, `characterBoundsAtIndex:` took about
  4.7 µs a character and a selection with its bounds about 11 µs; a page is still read
  whole within `PDF_TEXT_BUDGET`'s loop, so a dense page of 3000 characters takes about
  30 ms where it took about 15.
- **Alternatives:** `characterBoundsAtIndex:` with the index less the line breaks before
  it: cheaper, but it rests on undocumented behaviour that may differ between PDFs, and
  keeps the ink boxes. Calibrating that offset at each break against a selection of the
  next character: more code for the same reliance.
- **Not changed:** an unindented first line of a page goes on with the last paragraph of
  the page before (`mark_paragraphs`), so in the test's PDF `v }` from the second
  paragraph runs through the second page's first line.

## WV-0061 A click on a page or a PDF selects its window

- **Date:** 2026-11-17
- **Context:** The owner could not click to switch between windows when one showed a page:
  WebKit (and PDFKit) take a click on their view, winit never sees it, and so
  `Engine::click`, which selects the window under the pointer, never ran. Selecting the
  window took the keyboard.
- **Decision:** a local event monitor for `LeftMouseDown` (`WebViews::watch_clicks` in
  `webview/src/mac.rs`, installed with the key filter beside the side buttons' monitor)
  hit-tests the content view at the event's point; over a web view or a PDF view of edom's
  (not the extension popup) it reports `Event::Pressed { view }` and lets the event go on
  to the view. The shell calls `Engine::native_view_clicked(buffer)`, which looks up the
  window the last frame placed that view in (`Engine::native_view_window`) and selects it,
  unless a prompt is open. The click itself reaches the page as before (a link is followed,
  a field focused). The keys then follow the existing rule: in web insert state they go to
  the page; in web normal state the key filter takes the first responder back to edom on
  the next key, with the clicked window selected.
- **Tests:** `a_click_on_a_web_view_selects_its_window` (`engine/tests/web_surfaces.rs`,
  headless); windowed, `a_click_on_a_page_selects_its_window` posts real mouse events to
  AppKit's queue (the script step `click <x> <y> <page>`, now with the page to click), which
  pass the monitor in the invisible window as a mouse's do.
- **Not verified:** a click with the real mouse; a click on a PDF view (no test posts one;
  the PDF view's tag is checked by the same hit test as its click monitor's).
- **Alternatives:** observing the window's first responder (it changes on a click into a
  field, not on a click on a page's text, and also when edom moves it); subclassing
  WKWebView to override `mouseDown:` (no subclasses of WebKit's classes so far).

## WV-0062 ESC takes the keyboard back and leaves the page its focus; ESC again is the page's

- **Date:** 2026-11-19
- **Context:** ESC in insert state on a page went to normal state and also took the page's
  focus away twice over: the key monitor made the window's own view first responder on
  the key press, and `web-normal` blurred the focused field. Pages close what they show
  over a field (suggestion lists, menus, pop-ups) when it loses the focus, so the first
  ESC both left insert state and closed them, as if the page had had the ESC. The owner
  wants Vimium's split: the first ESC only changes state, ESC in normal state is the
  page's.
- **Decision:** ESC in insert state goes to the editor without moving the system's
  keyboard (`KeyTarget::HostKeepingFocus`: the key monitor hands the press and its
  release to the window's view and consumes them, the web view staying first
  responder), and `web-normal` no longer blurs. The page is marked `focus_kept`; while
  it is current, in normal state, with no prompt or extension pop-up, the shell keeps
  its web view first responder and hands every key to the editor the same way.
  `web-escape`, ESC in `web/normal`, gives the page a real ESC (`WebCommand::Key`, a
  key press and release sent to the web view). Scrolling with `j`/`k` sends arrow keys,
  which would move a kept field's caret, so it blurs the field first and the page lets
  the focus go; `i`, a prompt, another buffer or an extension's pop-up end it too.
- **Alternatives:** keeping the blur and only not moving first responder (the blur
  closes the same pop-ups); sending ESC to the page on the first ESC as before and a
  second ESC for the state (the opposite of Vimium's habit); routing every key to the
  editor without moving first responder at all times (Command chords then miss the
  menu's key equivalents more widely than needed).
- **Not checked in the app here:** the windowed key tests are not run on the owner's
  machine; the core and shell pieces are tested headless.

## WV-0063 A key that is the editor's takes the keyboard back from any view, a PDF view too

- **Date:** 2026-11-19
- **Context:** the key monitor moved the keyboard back to the window's own view only when
  a web view had it. A click into a PDF makes PDFKit's `PDFView` first responder; it is no
  web view, so the editor's keys stayed with it, and `SPC` (the leader) paged the PDF down
  instead of opening the leader.
- **Decision:** for a key whose target is the editor, the monitor makes the window's own
  view first responder whenever anything else is, not only a web view.
- **Alternatives:** recognising PDF views by class as well (the next native view would
  have the same bug); making PDF views refuse first responder (text selection with the
  mouse needs it).

## WV-0064 A PDF copy replaces a file only after a yes or with `:w!`

- **Date:** 2026-11-21
- **Context:** `pdf-save-as` asked "File <path> exists; overwrite?" and on yes copied with
  `copy_tree`, which creates the target exclusively, so the yes ended in "already exists".
  `:w FILE` over a file failed the same way, with the broker's message.
- **Decision:** `pdf_save_as` takes `replace`. Without it, a file at the target fails with
  Vim's "File exists (add ! to override)"; with it (a yes, or `:w!`), the source is read
  and written over the target with `write_atomic`, so the target is never half a copy.
  A directory's target named for the buffer is still never replaced (SEC-0101). The PDF
  zoom on the mode line runs `pdf-fit-width` (it ran `web-zoom-reset`, which needs a web
  page). A PDF buffer named from a URL is cleaned with `unicode::shown_name`, as titles
  are. The host gives every line break of the core's text model a zero box
  (`pdf::is_line_break`). `pdf-back` stays `local`, as `kill-buffer` is: the file it
  removes is the host's own temporary download.
- **Alternatives:** dropping the question and always refusing (the owner then has to
  delete the file by hand); removing the target and copying (a failure between the two
  loses the old file).

## WV-0065 The core checks the mirror's item bound, orders documents it replaced, and answers each find

- **Date:** 2026-11-21
- **Context:** `MIRROR_MAX_NODES` was documented as a bound the editor relies on, but only
  the script kept it. Documents were ordered by the millisecond in their names, so a late
  message of a document replaced in the same millisecond was taken as current. A failed
  find reported the last text searched for, not the one that failed, when a second find
  was sent before the first was answered. Any `about:` URL could open a window, where
  WV-0032 allows only `about:blank`.
- **Decision:**
  - The mirror thread drops a message holding more than `MIRROR_MAX_NODES` elements and
    texts (closes not counted; a patch's parts together), as a message it does not
    understand. The script stops one item short of the bound, since an element may add
    its alt or option text with itself.
  - A page remembers the last 16 documents its mirror was of; a message of one of them is
    older than the mirror's, whatever its millisecond.
  - The core keeps the finds it sent, oldest first, at most 64; an answer takes the oldest
    find of its page, and a failure names that find's text. WebKit answers a view's finds
    in the order they were asked.
  - A new-window navigation to `about:` is let through only for `about:blank`.
- **Alternatives:** carrying the text in `WebEvent::Found` (a change to the host's event,
  for what the core can know itself); a counter in document names (documents do not share
  a script context, so there is nothing to count with); `performance.timeOrigin`'s
  fraction (WebKit coarsens it).

## WV-0066 What a PDF chooses is cleaned before edom shows it; searches are bounded

- **Date:** 2026-11-22
- **Context:** spec/web/pdf.md R69, R80, R83, R99.
- **Decision:** outline and document titles are cleaned (`shown_name`, 200) when `Opened`
  arrives; a link's text, a `file:` link's path and the host's `Failed` message are
  cleaned (2000) where they are said; a search pattern is at most 1000 characters; a
  download's name loses leading dots and spaces as SEC-0101 says.
- **Tested:** `core/tests/pdf.rs::outline_titles_are_cleaned`,
  `::a_pdf_search_is_at_most_a_thousand_characters`, `::a_links_text_is_shown_cleaned`,
  `webview/src/pdf.rs::tests::download_names_are_plain`.

## WV-0067 A page's PDF is WebKit's to show; edom's PDF view opens it on `g P`

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R22, Q3. WV-0054 downloaded every PDF a
  page's main frame went to for edom's PDF view, so any page (a link, a script, a
  redirect, a window it opens) had PDFKit parse a file of its choosing in edom's own
  process, which has no sandbox of its own (SEC-0099).
- **Decision (owner, 2026-11-22):** a PDF from a website is shown by WebKit's own viewer
  inside the page, in WebKit's sandboxed processes. `web-pdf-open` (`g P` in normal state:
  `g` for the page's goto-and-view keys beside `g l` and `g r`, `P` for PDF; `C-c C-d` for
  "document" in Emacs keys, free in `web/emacs`) fetches the page's URL again through the
  view's data store (`startDownloadUsingRequest`, so with its cookies) for edom's PDF view;
  a response that is not a PDF is cancelled before it is written. A PDF on disk opens in
  edom's view as before. `web-save-next-pdf` and helia's capture are unchanged.
- **Alternatives:** keep WV-0054 and parse in a sandboxed helper (SEC-0099's plan, not
  built); ask each time a page goes to a PDF (a question per paper, and the parse still
  in edom's process on `y`).
- **Tested:** `core/tests/pdf.rs::a_pages_pdf_opens_in_edoms_view_only_when_the_owner_asks`,
  `webview/src/pdf.rs::tests::a_pages_pdf_is_shown_by_webkit_unless_captured`.

## WV-0068 What the core tells a page by itself comes as the answer to the script's wait

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R4, R7. WebKit runs `evaluateJavaScript` as a
  user gesture, so every `resync()` the core asked by itself gave the page activation
  (a window, a pasteboard write, a download) that the owner never gave. And the message
  handler took a message from any frame and world.
- **Decision:** a second handler, `edomWait`, registered with a reply
  (`addScriptMessageHandlerWithReply`) in edom's world. The script posts a wait; the host
  keeps the reply until the core sends `WebCommand::Tell` for that view, and answers
  with the messages (JSON arrays) or keeps up to 64 for the next wait. A reply is a
  promise's value: no gesture. The script acts only on the names it knows (`resync`,
  `clearHints`, `hints`, `replace`). `Eval` stays for what a command does. Both handlers
  drop a message not from the main frame or not from edom's world.
- **Alternatives:** `callAsyncJavaScript` (also run as a gesture); a private
  `_evaluateJavaScript:...withUserGesture:` (a private interface that changes security,
  which R2 forbids); a timer in the script polling the host (latency, and still a
  channel to build).
- **Tested:** `core/tests/web_security.rs::the_core_gives_a_page_no_activation_of_its_own_accord`;
  the channel in WebKit by `shell/tests/web.rs::hints_links_and_find_work_on_a_page_that_changes`
  (hints are cleared through it).

## WV-0069 Hint labels sit in a closed shadow root, and a label checks its element first

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R8. The labels were a `div` with ordinary
  inline styles: a page's style sheet could move or hide them, and an element could be
  moved under a label between labelling and choosing.
- **Decision:** the labels are drawn in a closed shadow root on a host whose inline
  declarations are all important, shown in the top layer (`popover="manual"`,
  `showPopover`) where WebKit has it; the script's observer restores the host's style and
  place if the page touches them. A chosen label calls `activateHint`, which activates the
  element only if its box is within 2 CSS px of where it was labelled and
  `elementFromPoint` at its centre is it or inside it; otherwise it posts `(moved DOC)`,
  the core says `The page moved what that hint was on` and asks for the labels again
  through WV-0068's channel.
- **Alternatives:** labels drawn by edom over the view (a native layer; exact, but the
  positions come from the page anyway and every scroll moves them).
- **Tested:** `core/tests/web_security.rs::a_hint_whose_element_moved_activates_nothing`,
  `shell/tests/web.rs::hints_links_and_find_work_on_a_page_that_changes`.

## WV-0070 The user agent follows the system's Safari; private pages run in Lockdown Mode

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R1, R34, Q10. The user agent said Safari 18.0
  whatever the system ran, which told pages apart from Safari; private pages ran with the
  whole of WebKit's surface (JIT included); R1's settings were WebKit's defaults, neither
  set nor read back.
- **Decision:** the application name is `Version/<Safari's CFBundleShortVersionString>
  Safari/605.1.15`, read once from `/Applications/Safari.app` (18.0 when it cannot be
  read). A setting `web-private-lockdown` (on by default) makes every private page's view,
  and the windows it opens, with `WKWebpagePreferences.lockdownModeEnabled`.
  `configure` sets `upgradeKnownHostsToHTTPS` on and element fullscreen off itself, and
  `WebViews::settings` reads them, Lockdown Mode and the application name back.
- **Alternatives:** Lockdown for one site at a time (a per-site list to keep; private is
  where the owner goes for what he does not trust); a user agent of edom's own (pages
  would serve it less than Safari).
- **Tested:** `webview/src/lib.rs::user_agent_tests::the_user_agent_follows_the_systems_safari`,
  `core/tests/web_security.rs::private_pages_are_locked_down_unless_the_owner_says_not`.


## WV-0071 A quit seals only a steady copy of the site data; earlier archives are kept and can be put back

- **Date:** 2026-11-24
- **Context:** the owner: "the latest restart logged me out of game.example and reset my
  settings on it" (spec/web/browser R200). On his machine (looked at without reading any
  site data) the archive was written at the 14:08 restart, the live directory was
  unpacked from it then, and game.example's origin directory was created at 14:13, after the
  restart: the archive sealed at that quit held no local storage of game.example.
- **Reproduction (windowed, invisible, a test home and key, `shell/tests/web.rs`):** local
  storage and IndexedDB written just before a quit, three seconds before, by an origin
  first written in a run whose store was restored, and by a page still writing when the
  quit began, each read back after a restart (the next run started at once) and after a
  later start. **All pass on main's code** (2026-11-24): the seal at a quit, the restore at
  a start and the restart's timing do not lose what a page wrote, in any case the tests
  could make. What else differs in the owner's run (days of use, many origins, extensions)
  was not reproduced. Not shown, but consistent with the evidence: WebKit removed
  game.example's data itself during the last run or at its start. A persistent store runs
  Intelligent Tracking Prevention (its `ResourceLoadStatistics/observations.db` is in the
  store and is archived with it, so its days of use now carry over between runs), and ITP
  removes a site's script-written storage (local storage, IndexedDB) after seven days of
  use without the owner interacting with that site; the store was made on 2026-11-17
  (WV-0059), seven days before. The seal then faithfully archived its absence. Whether
  WebKit counts edom's forwarded key presses as interaction is not known.
- **What was wrong all the same (found reading the quit path):** the quit sealed the live
  directory while every page was still open and WebKit's processes still running; a page
  writing then (or WebKit committing late) could change files during the seal, and after
  three such attempts the archive was written anyway, flagged only on standard error
  ("WebKit was still writing"), the live directory removed: a torn SQLite copy (its
  `-wal` cut mid-frame loses the newest data) replaced the good archive. Writes after the
  seal went to removed files. The live directory was removed before its note, so a quit
  cut short there left a note over half a directory, which the next start would seal over
  the archive. And there was no earlier archive to go back to.
- **Decision:**
  - At a quit (after the cookies are in), every view of a kept profile ends, its
    extensions are unloaded (background pages end), its store is let go, and no view of
    it is made again (`WebViews::close_profile`).
  - `SiteData::seal` waits until the live directory's listing (paths, sizes, modification
    times) has not changed for 600 ms (`SETTLE_QUIET`), at most 6 s (`SETTLE_MOST`), then
    seals; up to three attempts, each after waiting up to 600 ms for 200 ms of quiet. A
    copy that changed at every attempt is **not** sealed: the archive stays, the live
    directory and its note stay, and the next start (no WebKit writing) seals them, as
    after a crash. A start's re-seal of a left live directory waits for it to hold still
    too (a WebKit process of the last run may still be ending at a restart).
  - After the archive is in place the note is removed first, then the live directory.
  - Every seal keeps the archive it replaces as `site-data.sealed.bak.1` (`.bak.2`,
    `.bak.3` older; a hard link, so an archive is always in place). `web-restore-site-data`
    offers them ("1 sealed 5 minutes ago"), asks, and restarts; that quit opens the backup
    (key and profile checked, the rollback check not made: the owner asked for an older
    copy), seals it anew as the next generation (what it replaces becomes `.bak.1`, so a
    restore is undone the same way) and removes the live directory. A backup that does not
    open changes nothing.
- **Cost:** a quit with kept site data takes about 0.6 to 0.7 s more (measured in the
  windowed tests: 604 to 703 ms waiting, the seal itself about 30 ms). Three backups of
  the owner's 27 MB archive take about 80 MB more.
- **Alternatives:** a barrier through `fetchDataRecordsOfTypes:` after the views end (it
  orders nothing against the web processes' own messages to the network process; the
  file listing is what the seal reads); copying each SQLite database through SQLite's
  backup interface (a dependency, and WebKit holds the databases open); sealing only at
  the next start (the plain files would stay on disk between runs, against WV-0059);
  turning ITP off (no public interface does that for a `WKWebsiteDataStore`).
- **Tests:** `webview/src/sitedata.rs`: `a_quit_waits_for_the_files_to_hold_still`,
  `files_that_never_hold_still_are_kept_for_the_next_start`,
  `each_seal_keeps_the_archive_it_replaces`, `a_backup_is_restored_as_the_newest_archive`;
  `core/tests/web_profile.rs::restoring_site_data_from_an_earlier_copy`; windowed,
  `shell/tests/web.rs`: `site_data_written_just_before_a_quit_is_there_after_a_restart`,
  `site_data_written_seconds_before_a_quit_and_in_a_restored_store_is_kept`,
  `a_page_writing_until_the_quit_keeps_what_it_wrote` (all pass with the change; they
  passed on main too).
- **Open:** whether ITP removed game.example's data (a probe with a clock of its own, outside
  the owner's machine, could tell); if so, a decision on keeping ITP's state between runs
  or on how edom's keys count as interaction.
## WV-0072 WebKit's protections are read back from every view and store, and what a frame keeps is tested

- **Date:** 2026-11-24
- **Context:** spec/web/browser-security.md R1, R3, R25, R26, D1, D2, D19, D20. The
  threat model could not say whether fraud warnings, third-party cookie blocking,
  Intelligent Tracking Prevention or cookie partitioning hold in edom's stores.
- **Decision:** set what WebKit's public interface sets (fraud warnings, known hosts over
  https, no element fullscreen, as before) and read back everything it reports: the
  view's preferences, its store's persistence (`isPersistent`) and cookie policy
  (`WKHTTPCookieStore getCookiePolicy:`, read once per store). The macOS 27 SDK has no
  public setting for third-party cookies, partitioning or tracking prevention, and edom
  uses no `_`-prefixed one (R2), so those are what WebKit does by default; a windowed
  test (`third_party_cookies_and_storage_are_what_webkit_allows`, a frame of localhost in
  a page of 127.0.0.1 on the test's own listener, no network) establishes what a frame
  keeps in `default` and `private` in memory and in `default` on disk. A cookie whose
  `NSHTTPCookie.properties` name a partition is not written to the jar, which keeps none
  (R26). Safe Browsing's lists stay unverified: a known bad page is on the network.
- **Found (2026-11-24):** in every store a frame of another site keeps and is sent no
  cookie (not even its site's own), `hasStorageAccess()` is false, its `localStorage` is
  partitioned, and IndexedDB is not defined in a private page under Lockdown Mode:
  WebKit's full third-party cookie blocking and partitioning hold for an application.
- **Alternatives:** WebKit's private `_resourceLoadStatisticsEnabled` and
  `_WKWebsiteDataStoreConfiguration` (they would say and set ITP, but are private and may
  go); `WKCookiePolicyDisallow` for private (no site would work).
- **Tested:** `shell/tests/web.rs::third_party_cookies_and_storage_are_what_webkit_allows`
  (windowed), `webview/src/jar.rs::tests::a_cookie_held_for_one_site_is_known_by_its_partition`.

## WV-0073 An extension may be enabled for no site, and allowed one site at a time

- **Date:** 2026-11-24
- **Context:** spec/web/browser-security.md Q6: the owner wants an extension's host access
  per site, with "every site" as one answer. Enabling granted every pattern the manifest
  asked for.
- **Decision:** enabling an extension that asks for sites offers `y` (as before), `s` (its
  permissions and no site) and `n`. `web-extension-allow-site`, in a page, asks for one
  enabled extension whether it may read and change that site's pages (`y`), every site it
  asks for (`every`) or neither; the answer is kept as a granted pattern in the sealed
  extensions file and the extension is started again with it. No new dependency: the
  patterns were already granted per pattern.
- **Alternatives:** asking at the first page of each site (WebKit asks the host only when
  an extension calls `permissions.request`, not when a content script would match);
  Safari's per-site menu (no menu bar item in edom).
- **Tested:** `core/tests/web_extensions.rs::an_extension_gets_a_site_only_when_the_owner_allows_it`.

## WV-0074 Site data's earlier copies are forgotten with it and kept by age

- **Date:** 2026-11-24
- **Context:** spec/web/browser.md D47, D48. A profile cleared, or not saved, stayed
  readable in up to three backups, and three restarts in a row (each a seal) pushed every
  copy from before a loss out of them.
- **Decision:** `SiteData::forget_backups` removes `.bak.1` to `.bak.3`; `discard` (a
  profile not saved) and the host's whole-profile `ClearSiteData` (`web-clear-profile`)
  call it, and the editor forgets the copies it was told of and any restore asked for.
  Clearing one site does not rewrite the archives (they are sealed whole); it says the
  earlier copies keep the site, and the restore's question says cleared data comes back.
  Rotation by age: `.bak.1` is the archive before the newest, `.bak.2` the one before
  that, and `.bak.3` the newest archive sealed at least 24 hours (file modification time)
  before `.bak.2`, so restarts one after another keep a copy from a day or more back. A
  `.bak.1` that is already the archive (same inode: a quit cut short after the link) is
  not rotated again. Three archives at most, as before.
- **Alternatives:** more backups by day and week (more disk for every profile, and more
  copies of cleared data); opening each archive to drop one site at a clear (an archive
  is sealed whole; rewriting three at each clear costs seconds and can fail midway).
- **Tested:** `webview/src/sitedata.rs::tests::backups_outlast_restarts`,
  `::forgetting_a_profile_forgets_its_backups`, `::each_seal_keeps_the_archive_it_replaces`,
  `core/tests/web_profile.rs::clearing_site_data_reaches_or_names_the_earlier_copies`.

## WV-0075 A page may fill the screen, and edom says whose it is

- **Date:** 2026-12-30
- **Context:** the owner could not watch a video full screen: R1 turned WebKit's element
  full screen off, so that no page covers the line of death (R16) and draws a false prompt
  where edom asks for a password.
- **Decision:** on by default (`web-fullscreen`), without a question, as in every browser;
  WebKit wants a click or a key first. What keeps a page from passing for edom is a label
  over it in WebKit's full screen window, `<host> fills the screen. ESC leaves.`, for 4 s:
  an AppKit view, which the page cannot cover or see (R102). WebKit takes the web view out
  of edom's window meanwhile, so the host leaves it alone from `fullscreenState` 1 to 3,
  and brings it back for a question of the page, when its buffer is shown no more, and
  before it is removed.
- **Alternatives:** asking per site (a question for each video, which was the complaint);
  a label drawn by edom's script in the page (a compromised page can remove it); filling
  only edom's window (YouTube's button would not do what it says).
- **Tested:** see R102.

## WV-0076 Touch ID and passkeys are another browser's: `&` opens the page there

- **Date:** 2026-12-30
- **Context:** the owner signs in to a site with Apple and wants Touch ID. macOS shows
  its sheet in place of `appleid.apple.com/auth/authorize` through a system extension that
  handles the request only for a caller with a browser's entitlement, and passkeys for any
  site need `com.apple.developer.web-browser.public-key-credential`. Apple gives that one
  on request to the Account Holder of an organization's developer account, against its
  criteria for a browser (Apple's documentation of the entitlement, read 2026-12-30). edom
  is signed with a personal development certificate; macOS does not start an application
  that claims a restricted entitlement without a profile that has it.
- **Decision:** `web-browse-with-external-browser` (`&`, eww's key and name) opens the page
  in Safari, or in `web-external-browser`; on Apple's sign-in, the page that began it, and
  the echo area says so there (R103). The owner's alone, http and https only.
- **Alternatives:** `ASWebAuthenticationSession` (macOS opens it in the default browser or
  Safari, and gives back a callback URL, not the site's cookies: the same trip with less);
  asking Apple for the entitlement (when edom is published by an organization: then R35
  changes and this stays for other cases); private interfaces (refused, R2).
- **Tested:** see R103.

## WV-0077 Images are shown by the PDF view, as a page

- **Date:** 2026-12-31
- **Context:** the owner could not open a PNG: every file but a PDF was read as UTF-8 text.
- **Decision:** a file with the extension of an image format macOS decodes opens in a PDF
  buffer in `image-mode`: `NSImage` reads it and PDFKit makes it the one page of a
  document (spec/web/pdf.md R129, R130). Zoom, scrolling, placement in windows, sharing,
  `:w` and following the file are the PDF view's. Colours are never inverted. SVG stays
  text.
- **Alternatives:** decoding in Rust and drawing in edom's scene (a decoder a format, none
  for HEIC, and zoom and scrolling again: worth it when images are drawn inside text
  buffers); a web page around the image (web keys and the web's rules for a file).
- **Found:** `snapshot` and films (`cacheDisplayInRect:`) show a PDF view's images as white,
  those inside a PDF too. The window shows them: checked 2026-12-31 by capturing a test
  window as composited, for PNG, JPEG and HEIC.
- **Not done:** animation (one frame is shown); an SVG shown as a picture.
- **Tested:** see R129.
