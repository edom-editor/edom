# Decisions: the ad and tracker blocker

Same format as `../decisions.md`. Web pages are shown by WKWebView (decision 0013,
`webview.md`); this is the blocker for those pages. It is on by default.

Measurements here were made on 2026-11-15 on an Apple M1 Pro with 16 GB, macOS 27.0.1,
rustc 1.99.1, with other work running on the machine. The shell was a debug build unless a
line says release. The filter lists were fetched that day; they change daily, so the counts
will not repeat exactly.

## BL-0001 WebKit does the blocking; the core makes the rules

- **Date:** 2026-11-15
- **Context:** The request was a built-in blocker "akin to Arc, probably something like
  uBlock Origin". Invariant 5 says input never blocks, and the web view runs pages in
  other processes that the editor's thread never waits for (`webview.md`).
- **Decision:** Blocking is WebKit's own content blocking. The core converts filter lists
  in Adblock Plus syntax to content-rule-list JSON; the host compiles each list with
  `WKContentRuleListStore` and attaches the compiled lists to every view's
  `WKUserContentController`. WebKit then matches every request and applies hiding rules
  inside its own processes. There is no callback into this process per request, so the
  input path is what it was.
  - `core/src/blocker/convert.rs`: the converter. Pure, no dependencies beyond `url`
    (already a dependency; its IDNA code makes punycode).
  - `core/src/blocker/mod.rs`: the lists on disk, the settings, the allowlist, the
    commands, the thread `edom-blocker`.
  - `WebCommand::SetRuleLists { lists }` and `Editor::web_rule_list_event(id, RuleListEvent)`
    are the contract with the host, with `Editor::blocker_applies(url)`
    (`docs/engine.md`, "Web surfaces"). `engine` passes them on; `shell/src/web.rs`
    translates; `webview/src/mac.rs` has the WebKit calls.
- **What this cannot do**, because WebKit's rule language cannot: replace a blocked script
  by a harmless stand-in (`$redirect`), strip URL parameters (`$removeparam`), inject
  scriptlets (`##+js(...)`), hide by text content or XPath, add CSP headers. Those are
  what uBlock Origin has over a Safari content blocker, and they are what sites that
  detect blockers are answered with. The filters that need them are skipped and counted
  (BL-0003). WebKit also reports nothing about what it blocked: there is no count of
  blocked requests, and none is shown.
- **Alternatives:**
  - *Brave's `adblock` crate* (the engine of Brave's shields: full uBlock Origin network
    syntax, redirects, scriptlet resources). It decides per request, so it needs a place
    where every request of a page can be stopped, which WKWebView does not offer for
    `http:` and `https:` (see the next item). It is also a heavy dependency (it brings
    `regex`, `serde`, `rmp-serde`, `flate2`, `idna` and a dozen more), and the project's
    rule is to ask before adding one. It could still generate rule lists
    (`content_blocking` feature) in place of the converter here; the converter is 1,450
    lines and has no dependency, so that was not worth asking for.
  - *Intercepting requests in a proxy* (a local HTTP proxy the web views are pointed at,
    or `WKURLSchemeHandler`). A scheme handler cannot be registered for `http:` or
    `https:`. A proxy sees only host names for HTTPS unless it terminates TLS with a
    certificate of its own that the views are made to trust, which breaks certificate
    pinning and puts every page's traffic through our process: a callback per request,
    on the path of every page load, which is what this design avoids. It also cannot hide
    elements.
  - *Blocking in the injected script* (remove elements, patch `fetch`). The script runs
    after the request for the document and races the page's own scripts; it cannot stop a
    request made by the parser.
  - *`WKWebpagePreferences` content-blocker toggles or Safari's extensions.* A WKWebView
    in another application does not load Safari's content-blocker extensions.

## BL-0002 What is converted, and how

- **Date:** 2026-11-15
- **Context:** One rule WebKit cannot parse fails the whole list. What WebKit accepts was
  read from its source (`Source/WebCore/contentextensions/ContentExtensionParser.cpp`,
  `URLFilterParser.cpp`, `loader/ResourceLoadInfo.cpp`, WebKit `main` on 2026-11-15), not
  from the documentation, which is older: `url-filter` allows literal characters, `.`,
  `[...]` and `[^...]`, `?` `+` `*`, groups, `^` first and `$` last, ASCII only; no
  alternation, no `{n,m}`, no `\d`, no backreferences; a pattern that can match the empty
  string means every URL. `if-domain` and `unless-domain` must be lower-case ASCII, are
  never both in one rule and never empty. A list has at most 150,000 rules
  (`maxRuleCount`). A `css-display-none` rule with a selector WebKit cannot parse is
  dropped, not an error.
- **Decision:** A filter is converted only to a rule that blocks or hides exactly what the
  filter says, or less (one case, below); otherwise it is skipped and counted by reason.
  - **Patterns.** `||` becomes `^[^:]+://+([^:/]+\.)?`; `|` at either end becomes `^` or
    `$`; `*` becomes `.*`; `^` in the middle becomes `[^a-zA-Z0-9_.%-]`; `^` at the end
    becomes `([^a-zA-Z0-9_.%-].*)?$`, except after a bare host (`||host^`, most of every
    list), where it is `[:/]`, which is the same thing for a URL and much smaller. Every
    other character is a literal, escaped if the grammar needs it. A host that is not
    ASCII is written as punycode; any other non-ASCII pattern is skipped. A pattern of
    separators and wildcards only is skipped (it would come out as "every URL"). The one
    place where a rule matches less than its filter: a `^` that is followed by another `^`
    at the very end must match a character.
  - **Types.** `script`, `image`, `stylesheet`, `xmlhttprequest`, `subdocument`, `font`,
    `media`, `websocket`, `popup`, `ping`, `other`, `document` and their short names map to
    `resource-type`. A filter with no type gets every type except the page itself and
    pop-ups, as in Adblock Plus, written out: without that, a filter like `/ads/*` would
    block a page whose own address contains `/ads/`. This uses the resource types
    `top-document` and `child-document`, which are in current WebKit and not in Apple's
    documentation; the windowed test compiles a list that uses them. `$all` leaves the
    type out (everything). `object` has no counterpart.
  - **`$third-party`**, `~third-party` (and `3p`, `1p`, `first-party`): `load-type`.
    **`$match-case`**: `url-filter-is-case-sensitive`.
  - **`$domain=`** (and `from=`): `if-domain` for the included domains, each with the
    `*` prefix that makes WebKit match subdomains, or `unless-domain` if only excluded
    ones are given. Both at once cannot be said in one rule: an excluded domain outside
    the included ones is dropped, the same domain on both sides cancels, and a subdomain
    cut out of an included domain makes the filter skipped. Filters that differ only in
    their included domains become one rule.
  - **Exceptions** (`@@`): `ignore-previous-rules`, after all blocking rules. An exception
    without a type gets the same explicit types as a block, so it never matches a page
    itself. `$important` blocks come after the exceptions. `@@...$document` becomes an
    `ignore-previous-rules` for every request of the page (`if-domain` for `||host^`,
    `if-top-url` for anything else), last in every list. `$elemhide` and `$generichide`
    exceptions sit behind the hiding rules they cancel.
  - **Hiding filters**: `css-display-none` with `url-filter` `.*`. Selectors without a
    domain are joined 250 to a rule (those of the six default lists become 55 rules);
    selectors for the same set of domains are joined too. Only selectors the converter
    has checked itself are joined (balanced brackets and quotes, pseudo-classes from a
    known list), because one bad selector in a joined rule would silently take the other
    249 with it; any other selector gets a rule of its own for WebKit to take or drop.
    `#@#` is honoured: for every site the selector is removed, for one site the generic
    rule gets `unless-domain`, for the very site a rule is for the site is taken out.
  - **`$badfilter`** removes the filter it repeats, in whichever list.
  - **uBlock Origin's directives**: `!#if` blocks are evaluated with `ext_ublock` true
    and every other name false (not mobile, not Chromium, not Firefox, not Safari, no HTML
    filtering). `!#include` is followed when a list is fetched (BL-0004).
  - **Skipped:** `/regular expressions/`; `redirect=`, `removeparam=`, `csp=`,
    `denyallow=`, `replace=` and every option not named above; domains with a wildcard
    (`example.*`); `#?#`, `#$#`, `#%#`; `##+js(...)`; `##^`; procedural selectors
    (`:has-text`, `:xpath`, `:style`, `:upward`, `:matches-css`, `:-abp-...`); style
    injection.
- **Order and splitting.** `ignore-previous-rules` cancels every earlier rule of its own
  list and lists do not see one another. So the filters of all lists are taken together,
  and every rule list written is complete in itself. A hiding list is: generic hiding
  rules, `$generichide` exceptions, hiding rules for sites, `$elemhide` exceptions, page
  exceptions. A blocking list is: blocks, exceptions, `$important` blocks, page
  exceptions. When there are more rules than fit, the blocks (or hiding rules) are split
  and each part gets all the exceptions again. Hiding and blocking are separate lists
  because a blocking exception must not cancel hiding rules, and the other way round.
- **Rules per list:** 50,000 (`DEFAULT_RULES_PER_LIST`), not WebKit's 150,000. Compile
  time and the size of what must be recompiled when a list changes both grow with the
  list; four lists compile in parallel (BL-0005).
- **Tests** (`core/src/blocker/convert/tests.rs`): a parser for exactly WebKit's
  `url-filter` grammar that refuses everything else and doubles as a matcher; a matcher
  for Adblock Plus patterns written from the syntax's definition; a property test (3000
  cases) that every pattern converts to something inside the grammar that matches a URL
  only if the pattern does, and exactly when it does except in the one case named above;
  a second property test that arbitrary lines never produce a list outside what WebKit
  takes; table tests for options, domains, exceptions, order, splitting and the counts.
- **Alternatives:** leaving the type off untyped filters, as some Safari blockers do
  (smaller JSON, but blocks pages by address); one `ignore-previous-rules` for top-level
  documents after the blocks (it would also keep the generic hiding stylesheet from every
  page, since WebKit adds that only when a load saw no `ignore-previous-rules`); keeping
  each source list as its own rule list (an exception in EasyList would not exempt from a
  filter of EasyPrivacy); converting simple regular-expression filters (few, and the
  dialects differ).

## BL-0003 What the default lists convert to

- **Date:** 2026-11-15
- **Decision:** The default lists are EasyList, EasyPrivacy, Peter Lowe's ad and tracking
  server list in Adblock Plus format, and uBlock Origin's `filters.txt`, `privacy.txt`
  and `badware.txt` (`DEFAULT_BLOCKER_LISTS`). As fetched on 2026-11-15:

  | list | filters | converted | share | skipped, main reasons |
  |---|---:|---:|---:|---|
  | EasyList | 78,415 | 77,734 (53,614 blocking, 24,120 hiding) | 99.1% | 308 wildcard domains, 289 `#?#`/`#$#`, 40 style injection, 23 regular expressions |
  | EasyPrivacy | 56,657 | 56,577 | 99.9% | 31 `redirect`, 30 scriptlets |
  | Peter Lowe | 3,564 | 3,564 | 100% | none |
  | uBlock filters (with its 9 included parts) | 23,513 | 9,793 (4,598 blocking, 5,195 hiding) | 41.6% | 9,552 scriptlets, 1,204 procedural selectors, 1,069 wildcard domains, 1,005 `redirect`, 259 `denyallow`/`to`, 228 regular expressions |
  | uBlock privacy | 1,834 | 932 | 50.8% | 340 scriptlets, 215 `removeparam`, 206 `replace`/`uritransform`/`urlskip` |
  | uBlock badware | 4,874 | 4,527 | 92.9% | 157 regular expressions, 115 `denyallow`/`to` |

  Together: 133,776 rules in four rule lists (8,187 hiding; 50,000, 50,000 and 25,589
  blocking, each with the same 2,170 exceptions; 119,079 blocking rules in all), 31.9 MB
  of JSON. WebKit compiled all four.
- **uBlock Origin's lists are worth having** for what converts (about 15,000 filters that
  fix or extend EasyList), but less than half of `filters.txt` does: most of it is
  scriptlets, which are how uBlock Origin answers sites that detect blockers. Those sites
  will detect this one.
- The numbers are printed by `cargo run --release -p edom-core --example blocker_stats --
  FILE...` and by the command `blocker-status`.

## BL-0004 Lists on disk, fetched at run time, never in the repository

- **Date:** 2026-11-15
- **Context:** EasyList is GPL-3.0 or CC BY-SA 3.0, EasyPrivacy the same, uBlock Origin's
  lists GPL-3.0, Peter Lowe's list has terms of its own. The project is going under a
  permissive licence.
- **Decision:** No filter list and no excerpt of one is in the repository. Every filter in
  the tests was written for them. The lists are fetched when the blocker first runs.
  - **Where:** the directory given with `Editor::set_blocker_dir`; the shell passes
    `~/Library/Application Support/edom/blocker` (next to the session file), or the
    argument of `--blocker-dir`. Below it: `lists/<hash of the URL>.txt` (a list, with
    the lists it includes appended), `state.sexp` (settings: on or off, the list URLs,
    the allowlist, when each list was fetched, the ids of the rule lists last in force),
    and `compiled/`, which is WebKit's store and is written by WebKit only.
  - **How:** through `NetAccess::fetch` (`core/src/net.rs`) and `FileAccess`
    (`core/src/fs.rs`), on the thread `edom-blocker`, one thread a list while fetching.
    A list is fetched when it has no copy or the copy is older than four days
    (`BLOCKER_MAX_AGE`), and all of them by `blocker-update`. If a fetch fails, or the
    answer is not a list (it is empty or starts with `<`), or a list it includes cannot
    be had, the old copy stays in use and the reason is in `blocker-status`. The lists are
    looked at when the editor starts and when a page is opened and the last look is four
    days old, or ten minutes old if a fetch had failed.
  - **Nothing on the editor's thread waits.** `set_blocker_dir`, the commands and
    `blocker_applies` send a job and return; `poll_background` takes the result. The one
    read on the editor's thread is `state.sexp`, a few hundred bytes, once, when the
    directory is set, as the session file is read. `core/tests/blocker.rs` holds a list's
    server back and types meanwhile.
  - **A run without a directory has no blocker:** `--no-blocker`, `--no-web`, and every
    scripted, timed or measured run unless it names a directory (so tests and benches
    never read the user's directory and never fetch from the network by themselves).
  - **The list set is a setting:** `Editor::set_blocker_lists` and the command
    `blocker-set-lists URL...` (`default` stands for the default set). It is remembered.
- **Not done:** no checksum or signature of a list is checked (the lists publish none that
  could be relied on; they are fetched over HTTPS). The control Lisp cannot set the lists
  itself: the protocol has no message that runs a command or sets a variable (settings
  such as which-key's are core methods and commands, and this follows them). A list is
  not retried at once when its fetch fails.
- **The requests** carry what every fetch of the core carries: `User-Agent: edom`
  (`RealNet`), no cookies, nothing else. Each list's server therefore sees that this
  program asked, every four days.
- **Alternatives:** bundling the lists (licence); one combined list served by the project
  (a server to run, and redistribution under the lists' licences); fetching in the shell
  with `NSURLSession` (a second way to the network beside the choke point).

## BL-0005 Compiling: by id, cached by WebKit, in a process of its own

- **Date:** 2026-11-15
- **Context:** `WKContentRuleListStore` compiles asynchronously and keeps what it compiled
  in a directory under an identifier. But it parses the JSON on the main thread of the
  process that asks, before its compile queue sees it (the parser checks CSS selectors
  with code that must run there). Measured in the shell: 35 ms for the 1.7 MB hiding
  list, 212 ms for an 11.9 MB list of 50,000 rules, 50 ms for 3.5 MB: about 4
  microseconds a rule, with the editor's thread held for all of it. The compile itself
  then took 1.2 s, 3.1 s, 5.5 s and 7.3 s after the request for four lists one after
  another.
- **Decision:**
  - **Identifiers.** A rule list's id is `edom-blocker-<FNV-1a of the JSON and the
    converter's version>-<rule count>`. The host looks the id up first and compiles only
    what the store does not have, so a restart compiles nothing, and after an update only
    the rule lists that changed are compiled. Compiled lists of ours that are no longer
    in the set are removed from the store.
  - **The next start asks by id alone.** The ids last in force are in `state.sexp`. When
    the directory is set they go to the host with empty JSON, at once; WebKit found each
    in 1 to 2 ms. The conversion still runs (it is how a changed list is noticed) and
    ends with "the same lists" most days. A host that has lost a list says so and is
    given the JSON.
  - **Another process compiles.** The shell runs itself as `edom-shell
    --compile-rule-list <store> <id>` with the JSON on standard input, once for each list
    the store lacks, in parallel, each from a thread that waits for it
    (`WebViews::set_rule_compiler`, `edom_webview::compile_rule_list`). That process
    parses and compiles and exits; the shell then looks the list up. With this, all four
    lists were in force 3.8 s after they were asked for (each took 1.9 to 3.8 s), and the
    shell's main thread did no parsing. While that ran, from a cold start with nothing
    on disk (fetch from the loopback, conversion, four compilers), 600 keys fed one every
    10 ms were handled with p50 0.23 ms, p99 1.8 ms and a maximum of 7.0 ms from being
    posted. A host that sets no compiler compiles in its own process, with the stalls
    above.
  - **Conversion** of the six lists (6.6 MB of text) took 222 to 228 ms in a release
    build and 1.0 to 1.8 s in a debug build, on the blocker's thread.
  - **Disk:** the four compiled lists are 79 MB in WebKit's store; the lists' copies are
    6.6 MB.
- **`unsafe`** stays in `webview/src/mac.rs`: the store calls, the completion handlers
  (which retain the list WebKit hands them and push to a queue, like every other callback
  there), and the helper's run loop. Each block says why it is sound.
- **Alternatives:** compiling in process and accepting the stalls (a 0.3 s freeze every
  few days is small, but it is exactly what invariant 5 rules out, and it comes while the
  user is typing); many small lists so that each parse is short (every list needs all
  exceptions again, 2,170 rules today); keeping the converted JSON on disk so that the
  conversion need not run at start (31.9 MB more, to save a quarter of a second on a
  thread nobody waits for).

## BL-0006 Off for a site: the view gets no lists

- **Date:** 2026-11-15
- **Context:** Turning the blocker off for one site could be a rule
  (`ignore-previous-rules` with `if-domain`, last in every list) or a property of the
  view.
- **Decision:** The allowlist is the core's (`Editor::set_blocker_allowed`, in
  `state.sexp`); the host applies it per view. Before a view navigates its main frame,
  and after the navigation has passed `web_navigation`, the shell asks
  `Editor::blocker_applies(url)` and attaches the rule lists to that view's content
  controller or removes them. So a view that goes from a site on the allowlist to one
  that is not gets its rules back with that navigation, redirects included, since each
  is asked about. A site is its host without a leading `www.`; subdomains are included.
  `blocker-toggle-site` changes the list and reloads the page. `blocker-mode` off sends
  an empty set and every view loses its lists; on again, they come back from the store.
- **Why not the rule:** it is in the JSON, so every change of the allowlist would change
  every list's id and compile all 133,776 rules again, seconds of work for one keystroke.
- **Limits:** a change applies to what a view loads from then on. A page that is already
  shown keeps its hiding rules and its blocked requests stay blocked until it is loaded
  again (the site command reloads; `blocker-mode` does not). A page opened before the
  rules are in place, on a first run or after an update that changed the lists, is not
  blocked until it is loaded again.
- **Visible state:** `blocker-status` says for the page shown whether the blocker applies
  to it and why not, and writes the full report to the buffer `*blocker*`. The mode line
  was left alone (it is being changed elsewhere); an indicator there is not built.
  *Revised: the mode line's `blocker` segment shows `Editor::blocker_mode_line` on a web
  page (`blocker off`, `blocker off here`, `blocking`, `blocker starting`), and a click
  on it runs `blocker-status`.*

## BL-0007 Commands and keys

- **Date:** 2026-11-15
- **Decision:**

  | command | effect | evil | Emacs (on a web page) |
  |---|---|---|---|
  | `blocker-mode` | external | `SPC c t b` | `C-c C-b m` |
  | `blocker-toggle-site` | external | `g b` on a page, `SPC c t B` | `C-c C-b t` |
  | `blocker-update` | external | | `C-c C-b u` |
  | `blocker-status` | local | `g B` on a page, `SPC h b` | `C-c C-b s` |
  | `blocker-set-lists` | external | | |

  The Emacs keys are in `web/emacs` (`C-c` followed by a control key is a major mode's,
  as Emacs's key conventions keep `C-c LETTER` for the user). `g b` and `g B` are the
  core's, in `web/normal`; the `SPC` keys are the leader's, bound by the owner's
  configuration, not by the core.

  The first three and the last are `external`: they fetch from the network or reload a
  page. `blocker-status` writes its report buffer and nothing else. The shell has
  `--no-blocker` and `--blocker-dir <PATH>`.

## BL-0008 Testing, and what was seen in a real web view

- **Date:** 2026-11-15
- **Decision:**
  - `core/src/blocker/convert/tests.rs`: the converter (BL-0002).
  - `core/tests/blocker.rs`: the core with a `MemNet` and a `MemFs`, the test playing the
    host: first run, second run from the copies with the same ids, an old copy fetched
    again and kept when that fails, included lists, the allowlist, the switch, the
    commands and keys, a slow list that holds nothing up, the next run asking by id.
  - `shell/tests/web.rs`, `the_blocker_blocks_requests_and_hides_elements_in_the_web_view`
    (windowed, `just test-web`, not part of `check`): a server on the loopback serves a
    list of some forty filters written for the test, with one filter of every form the
    converter writes, and a page with a script and an image the list blocks, a script it
    does not, an element it hides, and fourteen `fetch` probes. Seen in WKWebView: WebKit
    compiled the list (so every form is well formed for the WebKit of macOS 27.0.1); the
    server was never asked for the blocked script or image while the blocker applied; the
    page's own script ran; the element's computed `display` was `none`; the page itself
    loaded although a filter matches its address; each probe was refused or let through as
    its filter says (`^` at the end against a query and against a longer word, `|` at the
    end, `*`, `$match-case`, a type that does not apply, an exception, `||` at the host, at
    a parent domain and not in the middle of a label); with the site on the allowlist the
    server was asked for everything and the element showed; a second start of the shell
    found the rules compiled and did not fetch the list again.
  - The six real lists were served from the loopback to the shell: WebKit compiled all
    four rule lists (BL-0005). No real site was browsed with them.
- **Page load with and without**, the same shell, a page on the loopback with 300
  subresources (40 stylesheets, 200 images, 60 scripts), none of which any filter
  matches, 7 loads after the first in each of 3 runs: about 150 ms from `browse-url` to
  loaded without the blocker (median of the two waits: 22 + 128 ms) and about 174 ms with
  the 133,776 real rules attached (19 + 154 ms). That is 24 ms for 301 requests, or 0.08
  ms a request, for matching alone. What a page gains when its ads are not fetched was
  not measured; it needs real pages.
- **Not measured or not verified:** memory of the compiled lists in WebKit's processes;
  anything on an older macOS (the types `top-document` and `child-document` need a recent
  WebKit, and an older one would refuse the lists whole); whether sites break, which only
  use will show.
