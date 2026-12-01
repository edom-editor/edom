//! What the browser bar reads about a page (WV-0026): how it arrived, how far it has
//! loaded, its history; and HTTPS first (P-03). The test plays the host's web view.

use edom_example_config as example_config;

use edom_core::{BufferId, Editor, MemNet, PageSecurity, WebCommand, WebEvent, WebPhase};

fn editor() -> Editor {
    let mut ed = example_config::editor();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed
}

fn state(ed: &mut Editor, buffer: BufferId, phase: WebPhase, url: &str, loading: bool) {
    state_at(ed, buffer, phase, url, loading, &[url], 0);
}

fn state_at(
    ed: &mut Editor,
    buffer: BufferId,
    phase: WebPhase,
    url: &str,
    loading: bool,
    history: &[&str],
    index: usize,
) {
    ed.web_event(
        buffer,
        WebEvent::State {
            phase,
            url: Some(url.to_owned()),
            title: Some("A page".to_owned()),
            loading,
            history: history.iter().map(|url| (*url).to_owned()).collect(),
            index,
        },
    );
    // The committed document's script speaks: its snapshot makes the mirror current, so
    // that a navigation of the page's is told to it (browser-security R19, R61).
    if phase == WebPhase::Committed {
        snap(ed, buffer);
    }
}

fn snap(ed: &mut Editor, buffer: BufferId) {
    static DOCS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let doc = DOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let before = ed.web_mirror_stats(buffer).map_or(0, |s| s.snapshots);
    ed.web_event(
        buffer,
        WebEvent::Message(format!(r#"(snap "9000-{doc}" 0 (o 1 "body") "Page" c)"#)),
    );
    let start = std::time::Instant::now();
    while ed.web_mirror_stats(buffer).map_or(0, |s| s.snapshots) == before {
        ed.poll_background();
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn security(ed: &mut Editor, buffer: BufferId, only_secure: bool, chain: Option<&[&str]>) {
    ed.web_event(
        buffer,
        WebEvent::Security {
            only_secure,
            certificates: chain.map(|chain| chain.iter().map(|s| (*s).to_owned()).collect()),
        },
    );
}

fn opens(commands: &[WebCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|command| match command {
            WebCommand::Open { url, .. } => Some(url.as_str()),
            _ => None,
        })
        .collect()
}

/// Where the page's document is told to go (R19's `replace`).
fn told(commands: &[WebCommand]) -> Vec<String> {
    commands
        .iter()
        .filter_map(|command| match command {
            WebCommand::Tell { message, .. } => {
                let parts: Vec<&str> = message.trim_matches(['[', ']']).split(',').collect();
                (parts.first() == Some(&"\"replace\""))
                    .then(|| parts.last().unwrap_or(&"").trim_matches('"').to_owned())
            }
            _ => None,
        })
        .collect()
}

const SECURE: &str = "https://www.example.test/start";
const CHAIN: &[&str] = &["www.example.test", "Example CA"];

// spec: web/browser#R15
#[test]
fn the_indicator_follows_what_the_view_says_of_each_document() {
    let mut ed = editor();
    let buffer = ed.browse(SECURE).unwrap();
    ed.take_web_commands();
    // Nothing has arrived: nothing is claimed.
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Unknown));
    state(&mut ed, buffer, WebPhase::Started, SECURE, true);
    state(&mut ed, buffer, WebPhase::Committed, SECURE, true);
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Unknown));
    security(&mut ed, buffer, true, Some(CHAIN));
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Secure));
    assert_eq!(ed.web_certificates(buffer).unwrap(), CHAIN);
    // An image over http arrives later.
    security(&mut ed, buffer, false, Some(CHAIN));
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Mixed));
    // The next document starts again from nothing.
    let next = "https://www.example.test/next";
    state(&mut ed, buffer, WebPhase::Started, next, true);
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Mixed));
    state(&mut ed, buffer, WebPhase::Committed, next, true);
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Unknown));
    security(&mut ed, buffer, true, Some(CHAIN));
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Secure));
    // A buffer that is no page has no indicator.
    assert_eq!(ed.page_security(1), None);
}

// spec: web/browser#R15
#[test]
fn a_page_over_http_is_not_secure_and_https_without_a_chain_is_not_claimed() {
    let mut ed = editor();
    let url = "http://127.0.0.1:8000/";
    let buffer = ed.browse(url).unwrap();
    state(&mut ed, buffer, WebPhase::Committed, url, false);
    security(&mut ed, buffer, false, None);
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::NotSecure));
    key(&mut ed, buffer, "web-page-info");
    assert_eq!(
        ed.message(),
        Some("http://127.0.0.1:8000/  not secure: over http")
    );

    let buffer = ed.browse("https://other.test/").unwrap();
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "https://other.test/",
        false,
    );
    security(&mut ed, buffer, true, None);
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::Unknown));
}

fn key(ed: &mut Editor, buffer: BufferId, command: &str) {
    ed.switch_to_buffer(buffer).unwrap();
    ed.run_command(command, None);
}

// spec: web/browser#R15
#[test]
fn page_info_shows_the_url_and_the_certificate() {
    let mut ed = editor();
    let buffer = ed.browse(SECURE).unwrap();
    state(&mut ed, buffer, WebPhase::Committed, SECURE, false);
    security(&mut ed, buffer, true, Some(CHAIN));
    key(&mut ed, buffer, "web-page-info");
    assert_eq!(
        ed.message(),
        Some(
            "https://www.example.test/start  secure: certificate for www.example.test from \
             Example CA"
        )
    );
    ed.set_evil(true);
    let described = ed
        .describe_key(&"g l".parse().expect("key syntax"))
        .expect("the key is bound")
        .command;
    assert_eq!(described, "web-page-info");
}

// spec: web/browser#R15
#[test]
fn progress_shows_while_a_load_is_under_way_and_history_says_where_it_goes() {
    let mut ed = editor();
    let buffer = ed.browse(SECURE).unwrap();
    state(&mut ed, buffer, WebPhase::Started, SECURE, true);
    ed.web_event(buffer, WebEvent::Progress(100));
    assert_eq!(ed.page_progress(buffer), Some(Some(100)));
    ed.web_event(buffer, WebEvent::Progress(700));
    assert_eq!(ed.page_progress(buffer), Some(Some(700)));
    state(&mut ed, buffer, WebPhase::Finished, SECURE, false);
    assert_eq!(ed.page_progress(buffer), None);
    assert_eq!(ed.page_can_go(buffer), Some((false, false)));

    let next = "https://www.example.test/next";
    state_at(
        &mut ed,
        buffer,
        WebPhase::Finished,
        next,
        false,
        &[SECURE, next],
        1,
    );
    assert_eq!(ed.page_can_go(buffer), Some((true, false)));
    state_at(
        &mut ed,
        buffer,
        WebPhase::Finished,
        SECURE,
        false,
        &[SECURE, next],
        0,
    );
    assert_eq!(ed.page_can_go(buffer), Some((false, true)));
}

/// HTTPS-only (decision 0190): a link to `http:` is loaded over `https:`; when that fails,
/// in TLS or because nothing answers, the owner is asked before plain `http:`, and his yes
/// lasts for the host for the rest of the run.
// spec: web/browser#R12, web/browser#R13, web/browser-security#R101
#[test]
fn a_link_to_http_is_loaded_over_https_first_and_asks_before_http() {
    let mut ed = editor();
    let buffer = ed.browse(SECURE).unwrap();
    state(&mut ed, buffer, WebPhase::Committed, SECURE, false);
    ed.take_web_commands();

    // Upgraded, and the upgrade works.
    assert!(!ed.web_navigation(buffer, "http://docs.example.test/a", true, false));
    assert_eq!(
        told(&ed.take_web_commands()),
        ["https://docs.example.test/a"]
    );
    assert!(ed.web_navigation(buffer, "https://docs.example.test/a", true, false));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "https://docs.example.test/a",
        false,
    );
    // A later failure is not a failed upgrade.
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: None,
            message: "offline".to_owned(),
            code: Some(-1009),
        },
    );
    assert!(ed.take_web_commands().is_empty());

    // Upgraded, and the upgrade fails in TLS: the owner is asked, in the minibuffer, and
    // his no loads nothing.
    assert!(!ed.web_navigation(buffer, "http://mitm.example.test/b", true, false));
    assert_eq!(
        told(&ed.take_web_commands()),
        ["https://mitm.example.test/b"]
    );
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: Some("https://mitm.example.test/b".to_owned()),
            message: "An SSL error has occurred".to_owned(),
            code: Some(-1200),
        },
    );
    assert_eq!(
        question(&ed),
        "mitm.example.test has no secure connection; load it over plain http? (y/n) "
    );
    assert!(ed.take_web_commands().is_empty());
    type_text(&mut ed, "n");
    press(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_web_commands().is_empty());
    assert!(
        ed.message().unwrap().contains("not loaded over http"),
        "{:?}",
        ed.message()
    );
    // Not remembered: the next link there is upgraded again.
    assert!(!ed.web_navigation(buffer, "http://mitm.example.test/b", true, false));
    assert_eq!(
        told(&ed.take_web_commands()),
        ["https://mitm.example.test/b"]
    );
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: Some("https://mitm.example.test/b".to_owned()),
            message: "An SSL error has occurred".to_owned(),
            code: Some(-1200),
        },
    );
    press(&mut ed, "C-g");
    assert!(ed.take_web_commands().is_empty());

    // Upgraded, and nothing answers on https: asked too; a yes loads http, remembered for
    // the host.
    assert!(!ed.web_navigation(buffer, "http://old.example.test/b", true, false));
    assert_eq!(
        told(&ed.take_web_commands()),
        ["https://old.example.test/b"]
    );
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: Some("https://old.example.test/b".to_owned()),
            message: "Could not connect to the server".to_owned(),
            code: Some(-1004),
        },
    );
    assert!(
        ed.take_web_commands().is_empty(),
        "nothing before the answer"
    );
    assert_eq!(
        question(&ed),
        "old.example.test has no secure connection; load it over plain http? (y/n) "
    );
    type_text(&mut ed, "y");
    press(&mut ed, "RET");
    assert_eq!(told(&ed.take_web_commands()), ["http://old.example.test/b"]);
    assert!(
        ed.message().unwrap().contains("not secure"),
        "{:?}",
        ed.message()
    );
    assert!(ed.web_navigation(buffer, "http://old.example.test/b", true, false));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "http://old.example.test/b",
        false,
    );
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::NotSecure));
    assert!(ed.web_navigation(buffer, "http://old.example.test/c", true, false));
    assert!(ed.take_web_commands().is_empty());
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "http://old.example.test/c",
        false,
    );

    // An https page that redirects back to http: the host has no https either, so the
    // owner is asked; his yes lets the page's navigation go.
    assert!(!ed.web_navigation(buffer, "http://loop.example.test/", true, false));
    ed.take_web_commands();
    assert!(ed.web_navigation(buffer, "https://loop.example.test/", true, false));
    assert!(!ed.web_navigation(buffer, "http://loop.example.test/", true, false));
    assert!(ed.take_web_commands().is_empty());
    assert_eq!(
        question(&ed),
        "loop.example.test has no secure connection; load it over plain http? (y/n) "
    );
    type_text(&mut ed, "y");
    press(&mut ed, "RET");
    assert_eq!(told(&ed.take_web_commands()), ["http://loop.example.test/"]);
    assert!(ed.web_navigation(buffer, "http://loop.example.test/", true, false));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "http://loop.example.test/",
        false,
    );

    // Not upgraded: addresses, single labels, local names, explicit ports, frames. (From a
    // local page: a public page's navigation to a local host is the owner's to allow,
    // spec/web/browser-security.md#R21.)
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "http://192.168.1.5/",
        false,
    );
    for url in [
        "http://127.0.0.1/",
        "http://localhost/",
        "http://printer.local/",
        "http://app.localhost/",
        "http://example.test:8080/",
    ] {
        assert!(ed.web_navigation(buffer, url, true, false), "{url}");
    }
    assert!(ed.web_navigation(buffer, "http://frame.example.test/", false, false));
    assert!(ed.take_web_commands().is_empty());
}

// spec: web/browser#R12, web/browser#R13
#[test]
fn a_host_typed_without_a_scheme_is_tried_over_https_then_http() {
    let mut ed = editor();
    let buffer = ed.browse("127.0.0.1:8000/index.html").unwrap();
    assert_eq!(
        opens(&ed.take_web_commands()),
        ["https://127.0.0.1:8000/index.html"]
    );
    // An address with a port: any failure falls back.
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: None,
            message: "An SSL error has occurred".to_owned(),
            code: Some(-1200),
        },
    );
    assert_eq!(
        opens(&ed.take_web_commands()),
        ["http://127.0.0.1:8000/index.html"]
    );
    // A public host: asked before http (decision 0190).
    let buffer = ed.browse("old.example.test/a").unwrap();
    assert_eq!(
        opens(&ed.take_web_commands()),
        ["https://old.example.test/a"]
    );
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: None,
            message: "Could not connect to the server".to_owned(),
            code: Some(-1004),
        },
    );
    assert!(ed.take_web_commands().is_empty());
    assert_eq!(
        question(&ed),
        "old.example.test has no secure connection; load it over plain http? (y/n) "
    );
    type_text(&mut ed, "y");
    press(&mut ed, "RET");
    assert_eq!(
        opens(&ed.take_web_commands()),
        ["http://old.example.test/a"]
    );
    // A URL typed with its scheme is what was asked for: no fallback.
    let buffer = ed.browse("https://secure.example.test/").unwrap();
    ed.take_web_commands();
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: None,
            message: "An SSL error has occurred".to_owned(),
            code: Some(-1200),
        },
    );
    assert!(ed.take_web_commands().is_empty());
}

/// A host that served a profile over https never falls back to http for it, in this run
/// or a later one; a private page never does (A-05, SEC-0054).
// spec: web/browser#R14
#[test]
fn a_host_seen_over_https_is_never_downgraded() {
    let fs = std::sync::Arc::new(edom_core::MemFs::new());
    fs.add_dir("/web");
    let mut ed = editor();
    ed.set_file_system(fs.clone());
    ed.set_web_https_hosts_file(Some("/web/https-hosts".into()));
    let buffer = ed.browse("https://shop.example.test/").unwrap();
    ed.take_web_commands();
    assert!(ed.web_navigation(buffer, "https://shop.example.test/", true, false));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "https://shop.example.test/",
        false,
    );
    assert!(ed.web_https_seen("default", "shop.example.test"));
    let saved = String::from_utf8(fs.file("/web/https-hosts").unwrap()).unwrap();
    // Kept as a salted digest, not the name (browser-security R27).
    assert!(saved.starts_with("edom-https-hosts 2 "), "{saved}");
    assert!(!saved.contains("shop.example"), "{saved}");
    assert_eq!(saved.lines().count(), 2, "{saved}");
    assert_eq!(fs.mode("/web/https-hosts"), Some(0o600));

    let mut again = editor();
    again.set_file_system(fs.clone());
    again.set_web_https_hosts_file(Some("/web/https-hosts".into()));
    let buffer = again.browse("shop.example.test").unwrap();
    again.take_web_commands();
    again.web_event(
        buffer,
        WebEvent::Failed {
            url: None,
            message: "Could not connect to the server".to_owned(),
            code: Some(-1004),
        },
    );
    assert!(again.take_web_commands().is_empty());
    assert!(again
        .message()
        .unwrap()
        .contains("served it over https before"));

    // The owner's own load in a private page, upgraded with edom's load: no fallback.
    let bank = again
        .browse_in_profile("http://login.example.test/", "private")
        .unwrap();
    again.take_web_commands();
    assert!(!again.web_navigation(bank, "http://login.example.test/", true, false));
    again.take_web_commands();
    again.web_event(
        bank,
        WebEvent::Failed {
            url: None,
            message: "Could not connect to the server".to_owned(),
            code: Some(-1004),
        },
    );
    assert!(again.take_web_commands().is_empty());
    assert!(again.message().unwrap().contains("private page"));
}

// spec: web/browser#R11
#[test]
fn a_page_may_not_navigate_its_top_level_to_a_data_url() {
    let mut ed = editor();
    let buffer = ed.browse(SECURE).unwrap();
    let data = "data:text/html,<h1>Your bank</h1>";
    assert!(!ed.web_navigation(buffer, data, true, false));
    assert!(ed.message().unwrap().contains("data: URL"));
    assert!(ed.web_navigation(buffer, data, false, false));
}

/// Words typed as a URL, and `web-search`, go to the search engine: DuckDuckGo unless set.
// spec: web/browser#R92
#[test]
fn words_are_searched_with_the_default_engine_and_hosts_are_opened() {
    let mut ed = editor();
    let scratch = ed.current_buffer();
    let url = |ed: &Editor, input: &str| ed.parse_location(input, scratch).unwrap().to_string();
    assert_eq!(
        url(&ed, "rust lifetimes"),
        "https://duckduckgo.com/?q=rust+lifetimes"
    );
    assert_eq!(url(&ed, "edom"), "https://duckduckgo.com/?q=edom");
    assert_eq!(url(&ed, "a&b=c"), "https://duckduckgo.com/?q=a%26b%3Dc");
    assert_eq!(url(&ed, "example.org"), "https://example.org/");
    assert_eq!(url(&ed, "localhost"), "https://localhost/");
    assert_eq!(url(&ed, "localhost:8080/x"), "https://localhost:8080/x");
    ed.run_command_with_args(
        "web-search",
        None,
        vec![edom_core::Value::Str("cat facts".to_owned())],
    );
    let page = ed.page(ed.current_buffer()).expect("a page");
    assert_eq!(page.url(), "https://duckduckgo.com/?q=cat+facts");
    assert!(ed.set_search_engine("ftp://x/%s").is_err());
    ed.set_search_engine("https://duckduckgo.com/?q=%s")
        .unwrap();
    assert_eq!(url(&ed, "two words"), "https://duckduckgo.com/?q=two+words");
    ed.set_evil(true);
    let found = ed
        .describe_key(&"SPC s o".parse().unwrap())
        .map(|d| d.command);
    assert_eq!(found.as_deref(), Some("web-search"));
}

// ----- certificates of the home network (SEC-0076) --------------------------------------

const FP: &str = "ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01";
const FP2: &str = "cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02cd02";

fn untrusted(ed: &mut Editor, buffer: BufferId, host: &str, fingerprint: &str) {
    ed.web_event(
        buffer,
        WebEvent::UntrustedCertificate {
            host: host.to_owned(),
            fingerprint: fingerprint.to_owned(),
            subject: "nas.local".to_owned(),
        },
    );
    ed.poll_background();
}

fn press(ed: &mut Editor, keys: &str) {
    let keys: edom_core::KeySeq = keys.parse().unwrap();
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

fn type_text(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
}

fn question(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

fn pins(commands: &[WebCommand]) -> Vec<(String, Vec<(String, String)>)> {
    commands
        .iter()
        .filter_map(|command| match command {
            WebCommand::SetCertificatePins { profile, pins } => {
                Some((profile.clone(), pins.clone()))
            }
            _ => None,
        })
        .collect()
}

// spec: web/browser#R139
#[test]
fn the_owner_pins_a_local_hosts_certificate_with_a_typed_key() {
    let mut ed = editor();
    let buffer = ed.browse("https://nas.local:8443/").unwrap();
    ed.take_web_commands();
    untrusted(&mut ed, buffer, "nas.local", FP);
    let asked = question(&ed);
    assert!(asked.contains("AB:01:AB:01"), "{asked}");
    assert!(
        asked.ends_with("Trust this certificate for nas.local? (yes / no) "),
        "{asked}"
    );
    // Lisp cannot answer it.
    type_text(&mut ed, "yes");
    let outcome = ed.run_command("exit-minibuffer", None);
    assert!(matches!(outcome, edom_core::KeyOutcome::Failed { .. }));
    assert_eq!(ed.web_certificate_pin("default", "nas.local"), None);
    press(&mut ed, "RET");
    assert_eq!(ed.web_certificate_pin("default", "nas.local"), Some(FP));
    let commands = ed.take_web_commands();
    assert_eq!(
        pins(&commands),
        [(
            "default".to_owned(),
            vec![("nas.local".to_owned(), FP.to_owned())]
        )]
    );
    assert!(commands
        .iter()
        .any(|c| matches!(c, WebCommand::Reload { buffer: b } if *b == buffer)));

    // A different certificate later asks again, loudly.
    untrusted(&mut ed, buffer, "nas.local", FP2);
    assert!(question(&ed).contains("CHANGED"), "{}", question(&ed));
    assert!(ed
        .message_log()
        .contains("WARNING: the certificate of nas.local CHANGED"));
    press(&mut ed, "RET");
    assert_eq!(
        ed.web_certificate_pin("default", "nas.local"),
        Some(FP),
        "RET is no"
    );
}

// spec: web/browser#R139
#[test]
fn a_public_host_is_never_offered_a_pin() {
    let mut ed = editor();
    let buffer = ed.browse("https://bank.example/").unwrap();
    ed.take_web_commands();
    untrusted(&mut ed, buffer, "bank.example", FP);
    assert!(ed.minibuffer().is_none());
    untrusted(&mut ed, buffer, "8.8.8.8", FP);
    assert!(ed.minibuffer().is_none());
    // Tailscale and private addresses are the home network's.
    untrusted(&mut ed, buffer, "media.tail1234.ts.net", FP);
    assert!(question(&ed).contains("media.tail1234.ts.net"));
}

// spec: web/browser#R12, web/browser#R13
#[test]
fn http_on_the_home_network_is_not_upgraded() {
    for url in [
        "http://nas.local/",
        "http://192.168.1.10/",
        "http://100.100.1.2/",
        "http://media.tail1234.ts.net/",
        "http://router.home.arpa/",
    ] {
        let mut ed = editor();
        let buffer = ed.browse(url).unwrap();
        let commands = ed.take_web_commands();
        assert_eq!(opens(&commands), [url], "{url} is loaded as it is");
        assert_eq!(ed.page_security(buffer), Some(PageSecurity::NotSecure));
    }
}

/// An HTTPS hosts file of a newer build, or one longer than this build reads, is left as
/// it is: the hosts are kept for the run, and the file never written over
/// (spec/web/browser.md#R194).
// spec: web/browser#R194
#[test]
fn a_newer_builds_https_hosts_file_is_left_as_it_is() {
    let newer = "edom-https-hosts 3 0123456789abcdef0123456789abcdef\nshape\tdefault\tx\n";
    let large = format!(
        "edom-https-hosts 2 0123456789abcdef0123456789abcdef\n{}",
        "default\t0000000000000000000000000000000000000000000000000000000000000000\n"
            .repeat(70_000)
    );
    for text in [newer.to_owned(), large] {
        let fs = std::sync::Arc::new(edom_core::MemFs::new());
        fs.add_dir("/web");
        fs.add_file("/web/https-hosts", &text);
        let mut ed = editor();
        ed.set_file_system(fs.clone());
        ed.set_web_https_hosts_file(Some("/web/https-hosts".into()));
        let buffer = ed.browse("https://shop.example.test/").unwrap();
        ed.take_web_commands();
        assert!(ed.web_navigation(buffer, "https://shop.example.test/", true, false));
        state(
            &mut ed,
            buffer,
            WebPhase::Committed,
            "https://shop.example.test/",
            false,
        );
        assert!(ed.web_https_seen("default", "shop.example.test"));
        assert_eq!(
            fs.file("/web/https-hosts").unwrap(),
            text.as_bytes(),
            "written over"
        );
    }
}

/// A URL typed with `http:` (or given by another application) is tried over `https:`; the
/// owner's yes to plain `http:` is the host's for the rest of the run in that profile only:
/// a private page still never loads it over `http:`, and the next run asks again
/// (decision 0190).
// spec: web/browser#R12, web/browser#R13, web/browser-security#R101
#[test]
fn a_typed_http_url_asks_before_plain_http_and_the_yes_lasts_the_run() {
    let mut ed = editor();
    let buffer = ed.browse("http://old.example.test/").unwrap();
    ed.take_web_commands();
    assert!(!ed.web_navigation(buffer, "http://old.example.test/", true, false));
    assert_eq!(
        opens(&ed.take_web_commands()),
        ["https://old.example.test/"]
    );
    ed.web_event(
        buffer,
        WebEvent::Failed {
            url: Some("https://old.example.test/".to_owned()),
            message: "Could not connect to the server".to_owned(),
            code: Some(-1004),
        },
    );
    assert_eq!(
        question(&ed),
        "old.example.test has no secure connection; load it over plain http? (y/n) "
    );
    type_text(&mut ed, "y");
    // Lisp cannot answer it.
    let outcome = ed.run_command("exit-minibuffer", None);
    assert!(matches!(outcome, edom_core::KeyOutcome::Failed { .. }));
    assert!(ed.take_web_commands().is_empty());
    press(&mut ed, "RET");
    assert_eq!(opens(&ed.take_web_commands()), ["http://old.example.test/"]);
    assert!(ed.message().unwrap().contains("which is not secure"));
    assert!(ed.web_navigation(buffer, "http://old.example.test/", true, false));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        "http://old.example.test/",
        false,
    );
    assert_eq!(ed.page_security(buffer), Some(PageSecurity::NotSecure));
    // Later in the run: no question.
    let again = ed.browse("http://old.example.test/other").unwrap();
    ed.take_web_commands();
    assert!(ed.web_navigation(again, "http://old.example.test/other", true, false));
    assert!(ed.minibuffer().is_none());

    // A private page is upgraded still, and never falls back.
    let private = ed
        .browse_in_profile("http://old.example.test/", "private")
        .unwrap();
    ed.take_web_commands();
    assert!(!ed.web_navigation(private, "http://old.example.test/", true, false));
    assert_eq!(
        opens(&ed.take_web_commands()),
        ["https://old.example.test/"]
    );
    ed.web_event(
        private,
        WebEvent::Failed {
            url: None,
            message: "Could not connect to the server".to_owned(),
            code: Some(-1004),
        },
    );
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_web_commands().is_empty());
    assert!(ed.message().unwrap().contains("private page"));

    // The next run asks again.
    let mut next = editor();
    let buffer = next.browse("http://old.example.test/").unwrap();
    next.take_web_commands();
    assert!(!next.web_navigation(buffer, "http://old.example.test/", true, false));
    assert_eq!(
        opens(&next.take_web_commands()),
        ["https://old.example.test/"]
    );
}

/// An `https:` page that sends a private page back to `http:` is refused: a private page
/// is never loaded over `http:`.
// spec: web/browser#R12, web/browser#R13
#[test]
fn a_private_page_redirected_to_http_is_refused() {
    let mut ed = editor();
    let buffer = ed
        .browse_in_profile("http://loop.example.test/", "private")
        .unwrap();
    ed.take_web_commands();
    assert!(!ed.web_navigation(buffer, "http://loop.example.test/", true, false));
    ed.take_web_commands();
    assert!(ed.web_navigation(buffer, "https://loop.example.test/", true, false));
    assert!(!ed.web_navigation(buffer, "http://loop.example.test/", true, false));
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_web_commands().is_empty());
    assert!(
        ed.message().unwrap().contains("never loaded over http"),
        "{:?}",
        ed.message()
    );
}
