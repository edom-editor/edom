//! Profiles of web pages (WV-0025): which store a page's view is of, moving a page to
//! another, the session keeping it, and the site data commands. The test plays the host.

use std::sync::Arc;

use edom_core::{
    Editor, KeyOutcome, KeySeq, MemNet, Value, WebCommand, WebSiteData, SITE_DATA_BUFFER,
};

fn editor() -> Editor {
    let mut ed = Editor::new();
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed
}

fn run(ed: &mut Editor, name: &str, args: &[&str]) -> KeyOutcome {
    let args = args.iter().map(|a| Value::Str((*a).to_owned())).collect();
    ed.menu_command(name, None, args)
}

fn ran(outcome: &KeyOutcome) -> bool {
    matches!(outcome, KeyOutcome::Ran { .. })
}

fn keys(ed: &mut Editor, keys: &str) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

// spec: web/browser#R93
#[test]
fn a_page_opens_in_the_profile_asked_for() {
    let mut ed = editor();
    let page = ed.browse("https://example.test/").unwrap();
    assert_eq!(ed.web_profile(page), "default");
    ed.take_web_commands();

    assert!(ran(&run(
        &mut ed,
        "browse-url-in-profile",
        &["private", "https://mail.example.test/"]
    )));
    let work = ed.current_buffer();
    assert_ne!(
        work, page,
        "a page of another profile gets a buffer of its own"
    );
    assert_eq!(ed.web_profile(work), "private");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Open {
            buffer: work,
            url: "https://mail.example.test/".to_owned(),
            profile: "private".to_owned(),
        }]
    );
    // Again in the same profile: the same buffer.
    let again = ed
        .browse_in_profile("https://mail.example.test/b", "private")
        .unwrap();
    assert_eq!(again, work);
    // An unknown profile is refused.
    assert!(!ran(&run(
        &mut ed,
        "browse-url-in-profile",
        &["shopping", "https://x.test/"]
    )));
    assert!(ed.message().unwrap_or("").contains("No profile"));
}

// spec: web/browser#R93
#[test]
fn the_profile_prompt_then_the_url_prompt() {
    let mut ed = editor();
    ed.run_command("browse-url-in-profile", None);
    assert!(ed.minibuffer().is_some());
    // The input starts as the current profile; replace it.
    keys(&mut ed, "C-a C-k");
    for c in "private".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().unwrap().prompt().contains("private"));
    for c in "https://bank.example.test/".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    keys(&mut ed, "RET");
    let page = ed.current_buffer();
    assert_eq!(ed.web_profile(page), "private");
    assert!(matches!(
        &ed.take_web_commands()[..],
        [WebCommand::Open { profile, .. }] if profile == "private"
    ));
}

// spec: web/browser#R94
#[test]
fn switching_a_page_to_another_profile_reloads_it_there() {
    let mut ed = editor();
    let page = ed.browse("https://example.test/a").unwrap();
    ed.take_web_commands();
    assert!(ran(&run(&mut ed, "web-switch-profile", &["private"])));
    assert_eq!(ed.web_profile(page), "private");
    assert_eq!(
        ed.take_web_commands(),
        [
            WebCommand::Close { buffer: page },
            WebCommand::Open {
                buffer: page,
                url: "https://example.test/a".to_owned(),
                profile: "private".to_owned(),
            }
        ]
    );
    // To the profile it is in: nothing happens.
    assert!(ran(&run(&mut ed, "web-switch-profile", &["private"])));
    assert!(ed.take_web_commands().is_empty());
    // Not in a page.
    let text = ed.create_buffer("notes");
    ed.switch_to_buffer(text).unwrap();
    assert!(!ran(&run(&mut ed, "web-switch-profile", &["private"])));
}

// spec: web/browser#R95
#[test]
fn the_session_keeps_no_private_page_and_old_profiles_come_back_as_default() {
    let net = Arc::new(MemNet::new());
    let mut ed = Editor::new();
    ed.set_fetcher(net.clone());
    ed.set_web_host(true);
    let plain = ed.browse("https://example.test/").unwrap();
    ed.browse_in_profile("https://secret.example.test/", "private")
        .unwrap();
    // The page the window shows is loaded at once when the session comes back.
    ed.switch_to_buffer(plain).unwrap();
    let text = ed.session().to_text();
    assert!(text.contains("https://example.test/"), "{text}");
    assert!(!text.contains("secret.example.test"), "{text}");
    assert!(!text.contains("(profile"), "{text}");

    // A session written when there were work and banking profiles (WV-0034): their pages
    // come back in the default profile.
    let old = text.replace(
        "\"https://example.test/\"",
        "\"https://example.test/\") (profile \"work\"",
    );
    assert!(old.contains("(profile \"work\")"), "{old}");
    let read = edom_core::SavedSession::from_text(&old).unwrap();
    let mut back = Editor::new();
    back.set_fetcher(net);
    back.set_web_host(true);
    back.restore_session(&read);
    let opened = back.take_web_commands();
    assert!(
        opened.iter().any(|c| matches!(c,
            WebCommand::Open { url, profile, .. }
                if url == "https://example.test/" && profile == "default")),
        "{opened:?}"
    );
}

// spec: web/browser#R96
#[test]
fn which_profiles_are_saved() {
    let mut ed = editor();
    assert!(ed.web_profile_saved("default"));
    assert!(!ed.web_profile_saved("private"));
    assert!(ran(&run(
        &mut ed,
        "web-set-profile-saved",
        &["default", "no"]
    )));
    assert!(!ed.web_profile_saved("default"));
    assert!(!ran(&run(
        &mut ed,
        "web-set-profile-saved",
        &["private", "yes"]
    )));
    assert!(!ed.web_profile_saved("private"));
    // The profiles that are gone (WV-0034) are unknown.
    for gone in ["work", "banking"] {
        assert!(!ran(&run(&mut ed, "web-set-profile-saved", &[gone, "yes"])));
        assert!(!ran(&run(
            &mut ed,
            "browse-url-in-profile",
            &[gone, "https://x.test/"]
        )));
    }
}

// spec: web/browser#R99
#[test]
fn site_data_is_listed_by_profile() {
    let mut ed = editor();
    assert!(ran(&run(&mut ed, "web-site-data", &[])));
    let asked: Vec<String> = ed
        .take_web_commands()
        .into_iter()
        .filter_map(|c| match c {
            WebCommand::FetchSiteData { profile } => Some(profile),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["default", "private"]);
    let site = |site: &str, kinds: &[&str]| WebSiteData {
        site: site.to_owned(),
        kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
    };
    ed.web_site_data(
        "default",
        vec![
            site("example.com", &["Cookies", "LocalStorage"]),
            site("news.test", &["DiskCache"]),
        ],
    );
    assert!(
        ed.find_buffer(SITE_DATA_BUFFER).is_none(),
        "not before all answered"
    );
    ed.web_site_data("private", vec![site("secret.test", &["Cookies"])]);
    let listing = ed.find_buffer(SITE_DATA_BUFFER).expect("the listing");
    assert_eq!(ed.current_buffer(), listing);
    let text = ed.buffer(listing).unwrap().text();
    assert!(
        text.contains("default (cookies saved, encrypted)"),
        "{text}"
    );
    // A host that keeps the default profile's site data says so (WV-0059); never for
    // private, nor for a profile that is not saved.
    ed.set_web_site_data_kept("default", true);
    ed.set_web_site_data_kept("private", true);
    assert!(ed.web_site_data_kept("default"));
    assert!(!ed.web_site_data_kept("private"));
    ed.set_web_profile_saved("default", false).unwrap();
    assert!(!ed.web_site_data_kept("default"));
    ed.set_web_profile_saved("default", true).unwrap();
    assert!(
        text.contains("  example.com  Cookies, LocalStorage"),
        "{text}"
    );
    assert!(
        text.contains("private (never saved)\n  secret.test  Cookies"),
        "{text}"
    );
    assert!(
        !text.contains("work") && !text.contains("banking"),
        "{text}"
    );
    assert!(ed.buffer(listing).unwrap().is_read_only());
}

// spec: web/browser#R99
#[test]
fn clearing_one_site_or_a_profile() {
    let mut ed = editor();
    let page = ed
        .browse_in_profile("https://www.Example.test/x", "private")
        .unwrap();
    ed.take_web_commands();
    assert!(ran(&run(
        &mut ed,
        "web-clear-site-data",
        &["private", ".Example.TEST"]
    )));
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::ClearSiteData {
            profile: "private".to_owned(),
            site: Some("example.test".to_owned()),
        }]
    );
    ed.web_site_data_cleared("private", &["example.test".to_owned()]);
    assert_eq!(
        ed.message(),
        Some("Cleared the data of example.test in the private profile")
    );

    // With one argument it asks for the site, offering the page's host.
    ed.switch_to_buffer(page).unwrap();
    run(&mut ed, "web-clear-site-data", &["private"]);
    assert_eq!(ed.minibuffer().unwrap().buffer(), ed.current_buffer());
    keys(&mut ed, "RET");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::ClearSiteData {
            profile: "private".to_owned(),
            site: Some("www.example.test".to_owned()),
        }]
    );

    // A whole profile, only after yes.
    run(&mut ed, "web-clear-profile", &["private"]);
    assert!(ed.minibuffer().unwrap().prompt().contains("yes or no"));
    for c in "no".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    keys(&mut ed, "RET");
    assert!(ed.take_web_commands().is_empty());
    assert!(ran(&run(&mut ed, "web-clear-profile", &["private", "yes"])));
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::ClearSiteData {
            profile: "private".to_owned(),
            site: None,
        }]
    );
}

// spec: web/browser#R99
#[test]
fn without_web_views_there_is_no_site_data() {
    let mut ed = Editor::new();
    ed.set_fetcher(Arc::new(MemNet::new()));
    assert!(!ran(&run(&mut ed, "web-site-data", &[])));
    assert!(!ran(&run(
        &mut ed,
        "web-clear-site-data",
        &["default", "example.test"]
    )));
}

/// `web-restore-site-data` (WV-0071): only where the host keeps site data and has an
/// earlier copy; it asks which copy, then whether, then restarts; the host reads the
/// request at quit. From Lisp, the copy and yes or no.
// spec: web/browser#R199
#[test]
fn restoring_site_data_from_an_earlier_copy() {
    let mut ed = editor();
    assert!(!ran(&run(&mut ed, "web-restore-site-data", &[])));
    ed.set_web_site_data_kept("default", true);
    assert!(!ran(&run(&mut ed, "web-restore-site-data", &[])));

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    ed.set_web_site_data_backups("default", vec![(1, now - 300), (2, now - 7200)]);
    assert!(!ran(&run(&mut ed, "web-restore-site-data", &["4", "yes"])));
    assert_eq!(ed.web_site_data_restore("default"), None);

    // Asked: which copy, then yes or no.
    run(&mut ed, "web-restore-site-data", &[]);
    assert!(ed.minibuffer().unwrap().prompt().contains("site data from"));
    ed.handle_key(edom_core::KeyChord::char('2'));
    keys(&mut ed, "TAB RET");
    let prompt = ed.minibuffer().unwrap().prompt().to_owned();
    assert!(prompt.contains("as sealed 2 hours ago"), "{prompt}");
    assert!(prompt.contains("restart edom? (yes or no)"), "{prompt}");
    for c in "no".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    keys(&mut ed, "RET");
    assert_eq!(ed.web_site_data_restore("default"), None);
    assert!(!ed.take_requests().restart);

    run(&mut ed, "web-restore-site-data", &["2"]);
    for c in "yes".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    keys(&mut ed, "RET");
    assert_eq!(ed.web_site_data_restore("default"), Some(2));
    let requests = ed.take_requests();
    assert!(requests.quit && requests.restart);

    // From Lisp: no restart, and "no" takes it back.
    assert!(ran(&run(&mut ed, "web-restore-site-data", &["1", "no"])));
    assert_eq!(ed.web_site_data_restore("default"), None);
    assert!(ran(&run(&mut ed, "web-restore-site-data", &["1", "yes"])));
    assert_eq!(ed.web_site_data_restore("default"), Some(1));
    assert!(
        ed.message()
            .unwrap()
            .contains("as sealed 5 minutes ago is put back"),
        "{:?}",
        ed.message()
    );
    assert!(!ed.take_requests().restart);
}

/// Clearing a profile whole forgets its earlier copies (and a restore asked for); clearing
/// one site says the copies keep it, and the restore's question says a copy brings cleared
/// data back (spec/web/browser.md D47).
// spec: web/browser#R202
#[test]
fn clearing_site_data_reaches_or_names_the_earlier_copies() {
    let mut ed = editor();
    ed.set_web_site_data_kept("default", true);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    ed.set_web_site_data_backups("default", vec![(1, now - 300), (2, now - 7200)]);
    // One site: the copies keep it, and the owner is told.
    assert!(ran(&run(
        &mut ed,
        "web-clear-site-data",
        &["default", "mail.example", "yes"]
    )));
    ed.web_site_data_cleared("default", &["mail.example".to_owned()]);
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("earlier copies"), "{said}");
    run(&mut ed, "web-restore-site-data", &["1"]);
    let prompt = ed.minibuffer().unwrap().prompt().to_owned();
    assert!(prompt.contains("cleared"), "{prompt}");
    keys(&mut ed, "C-g");
    // The whole profile: the copies go with it.
    assert!(ran(&run(&mut ed, "web-restore-site-data", &["1", "yes"])));
    assert!(ran(&run(&mut ed, "web-clear-profile", &["default", "yes"])));
    assert!(ed.web_site_data_backups("default").is_empty());
    assert_eq!(ed.web_site_data_restore("default"), None);
    assert!(!ran(&run(&mut ed, "web-restore-site-data", &["1", "yes"])));
}
