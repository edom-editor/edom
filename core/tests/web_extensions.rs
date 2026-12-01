//! Safari web extensions without a host (WV-0035 to WV-0040): the test plays the host. It
//! reports the extensions it found, answers the editor's extension commands as WebKit's
//! controller would and reports what the extensions do.

use std::path::PathBuf;
use std::sync::Arc;

use edom_core::{
    BufferId, Editor, FileSeal, KeyOutcome, KeySeq, MemFs, MemNet, WebCommand, WebEvent,
    WebExtensionCommand, WebExtensionEvent, WebExtensionFound, WebExtensionManifest,
    WebExtensionQuestion, WebExtensionTabAction, WebPhase,
};

const FILE: &str = "/home/me/web/extensions";
const ID: &str = "com.example.vault.SafariExtension";
const TEAM: &str = "ABCDE12345";
const UNIQUE: &str = "0a1b2c3d-0000-4000-8000-00000000abcd";

fn key(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let keys: KeySeq = keys.parse().expect("key syntax");
    let mut outcome = KeyOutcome::Pending;
    for chord in keys.chords() {
        outcome = ed.handle_key(*chord);
    }
    outcome
}

fn type_text(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
}

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/web");
    fs
}

fn editor(fs: &Arc<MemFs>) -> Editor {
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_web_extension_host(true);
    ed.set_web_extensions_file(Some(PathBuf::from(FILE)));
    ed
}

fn found(team: Result<Option<&str>, &str>) -> WebExtensionFound {
    WebExtensionFound {
        id: ID.to_owned(),
        path: PathBuf::from("/Applications/Vault.app/Contents/PlugIns/Vault.appex"),
        name: "Vault".to_owned(),
        app: "Vault".to_owned(),
        version: "2.0".to_owned(),
        signature: team
            .map(|team| team.map(str::to_owned))
            .map_err(str::to_owned),
    }
}

fn broken() -> WebExtensionFound {
    WebExtensionFound {
        id: "org.example.broken".to_owned(),
        path: PathBuf::from("/Applications/Broken.app/Contents/PlugIns/Broken.appex"),
        name: "Broken".to_owned(),
        app: "Broken".to_owned(),
        version: "1".to_owned(),
        signature: Err("its signature is not valid".to_owned()),
    }
}

fn manifest() -> WebExtensionManifest {
    WebExtensionManifest {
        name: "Vault".to_owned(),
        version: "2.0".to_owned(),
        permissions: vec!["storage".to_owned(), "tabs".to_owned()],
        patterns: vec!["<all_urls>".to_owned()],
        action: true,
        errors: Vec::new(),
        fresh_id: UNIQUE.to_owned(),
    }
}

/// The extension commands sent since the last call (the others are dropped).
fn ext_commands(ed: &mut Editor) -> Vec<WebExtensionCommand> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Extension(command) => Some(command),
            _ => None,
        })
        .collect()
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|active| active.prompt().to_owned())
        .unwrap_or_default()
}

/// Enable the extension the way the owner does, and report it started.
fn enable(ed: &mut Editor) {
    ed.run_command("web-extension-enable", None);
    assert!(
        prompt(ed).starts_with("Enable web extension"),
        "{}",
        prompt(ed)
    );
    key(ed, "RET");
    assert_eq!(
        ext_commands(ed),
        [WebExtensionCommand::Open {
            id: ID.to_owned(),
            path: found(Ok(Some(TEAM))).path,
        }]
    );
    ed.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(manifest()),
    });
    let asked = prompt(ed);
    assert!(
        asked.contains("Vault (signed by team ABCDE12345) asks for permissions storage, tabs")
            && asked.contains("access to every site")
            && asked.contains("Grant all and enable it for those sites (y), only for the sites you allow one by one (s), or not (n)?"),
        "{asked}"
    );
    type_text(ed, "y");
    key(ed, "RET");
    started(ed, "default");
}

/// The editor asked the host to start the extension in `profile`; say it did.
fn started(ed: &mut Editor, profile: &str) {
    let commands = ext_commands(ed);
    let start = commands
        .iter()
        .find_map(|command| match command {
            WebExtensionCommand::Start {
                id,
                profile: place,
                grants,
            } if id == ID && place == profile => Some(grants.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no start in {profile}: {commands:?}"));
    assert_eq!(start.unique_id, UNIQUE);
    assert_eq!(start.granted_permissions, ["storage", "tabs"]);
    assert_eq!(start.granted_patterns, ["<all_urls>"]);
    ed.web_extension_event(WebExtensionEvent::Started {
        id: ID.to_owned(),
        profile: profile.to_owned(),
        result: Ok(()),
    });
}

fn open(ed: &mut Editor, url: &str) -> BufferId {
    ed.browse(url).expect("the page opens")
}

fn state(ed: &mut Editor, buffer: BufferId, url: &str, title: Option<&str>, loading: bool) {
    ed.web_event(
        buffer,
        WebEvent::State {
            phase: if loading {
                WebPhase::Committed
            } else {
                WebPhase::Finished
            },
            url: Some(url.to_owned()),
            title: title.map(str::to_owned),
            loading,
            history: vec![url.to_owned()],
            index: 0,
        },
    );
}

// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn an_extension_is_enabled_only_by_the_owners_yes_and_its_signature_is_checked() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM))), broken()]);
    // Nothing runs before the owner says so.
    assert!(ext_commands(&mut ed).is_empty());
    let listed = ed.web_extensions();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|status| !status.enabled));
    let refused = listed
        .iter()
        .find(|s| s.id == "org.example.broken")
        .unwrap();
    assert!(refused.problem.as_deref().unwrap().contains("not valid"));

    // A broken signature is not offered.
    ed.run_command("web-extension-enable", None);
    let offered: Vec<String> = ed
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(offered, [format!("Vault ({ID})")]);
    key(&mut ed, "RET");
    ext_commands(&mut ed);
    ed.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(manifest()),
    });
    assert!(prompt(&ed).contains("Grant all and enable it for those sites (y)"));

    // Lisp (run-command, no key) cannot answer the question.
    type_text(&mut ed, "y");
    let outcome = ed.run_command("exit-minibuffer", None);
    assert!(
        matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("typed by the owner")),
        "{outcome:?}"
    );
    assert!(
        prompt(&ed).contains("Grant all"),
        "the question is still open"
    );
    assert!(ext_commands(&mut ed).is_empty());

    // Left without an answer: not enabled.
    key(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert!(ext_commands(&mut ed).is_empty());
    assert!(!ed.web_extensions().iter().any(|s| s.enabled));
    assert!(fs.file(FILE).is_none());

    // n: not enabled either.
    ed.run_command("web-extension-enable", None);
    key(&mut ed, "RET");
    // Read once already: asked at once.
    assert!(prompt(&ed).contains("Grant all"), "{}", prompt(&ed));
    key(&mut ed, "RET");
    assert!(ed.message().unwrap_or("").contains("not enabled"));
    assert!(ext_commands(&mut ed).is_empty());

    // y from the keyboard: enabled, granted, kept, started.
    enable_again(&mut ed);
    let text = String::from_utf8(fs.file(FILE).unwrap()).unwrap();
    assert!(text.starts_with("edom-web-extensions 1\n"), "{text}");
    assert!(
        text.contains(&format!("extension\t{ID}\t{TEAM}\t{UNIQUE}\t-")),
        "{text}"
    );
    assert!(
        text.contains(&format!("grant\t{ID}\tpermission\ttabs")),
        "{text}"
    );
    assert!(
        text.contains(&format!("grant\t{ID}\tpattern\t<all_urls>")),
        "{text}"
    );
    assert_eq!(fs.mode(FILE), Some(0o600));
    let status = ed
        .web_extensions()
        .into_iter()
        .find(|s| s.id == ID)
        .unwrap();
    assert!(
        status.enabled && status.running == ["default"],
        "{status:?}"
    );
}

/// The second time `web-extension-enable` is asked for the extension, read already.
fn enable_again(ed: &mut Editor) {
    ed.run_command("web-extension-enable", None);
    key(ed, "RET");
    assert!(prompt(ed).contains("Grant all"), "{}", prompt(ed));
    type_text(ed, "y");
    key(ed, "RET");
    started(ed, "default");
}

// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn an_enabled_extension_starts_again_next_run_unless_its_team_changed() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);

    // The next run: read and started without a question.
    let mut next = editor(&fs);
    next.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    assert!(matches!(
        ext_commands(&mut next).as_slice(),
        [WebExtensionCommand::Open { .. }]
    ));
    next.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(WebExtensionManifest {
            fresh_id: "ffff0000-0000-4000-8000-000000000000".to_owned(),
            ..manifest()
        }),
    });
    assert!(next.minibuffer().is_none());
    // The same identifier as before, so the same storage.
    started(&mut next, "default");

    // Signed by another team now: not loaded.
    let mut other = editor(&fs);
    other.web_extensions_found(vec![found(Ok(Some("ZZZZZ99999")))]);
    assert!(ext_commands(&mut other).is_empty());
    let message = other.message().unwrap_or("").to_owned();
    assert!(
        message.contains("signed by team ABCDE12345 when it was enabled"),
        "{message}"
    );
    // A broken signature: not loaded.
    let mut broken_run = editor(&fs);
    broken_run.web_extensions_found(vec![found(Err("its signature is not valid"))]);
    assert!(ext_commands(&mut broken_run).is_empty());

    // Disabling forgets it.
    next.run_command("web-extension-disable", None);
    key(&mut next, "RET");
    assert!(matches!(
        ext_commands(&mut next).as_slice(),
        [WebExtensionCommand::Stop { profile: None, .. }]
    ));
    let text = String::from_utf8(fs.file(FILE).unwrap()).unwrap();
    assert_eq!(text, "edom-web-extensions 1\n");
}

// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn page_buffers_are_tabs_the_shown_one_active() {
    let fs = files();
    let mut ed = editor(&fs);
    let first = open(&mut ed, "https://one.example/");
    let commands = ed.take_web_commands();
    assert!(matches!(commands[0], WebCommand::Open { buffer, .. } if buffer == first));
    assert_eq!(
        commands[1..],
        [WebCommand::Extension(WebExtensionCommand::Activate {
            buffer: first
        })]
    );
    // Nothing new: nothing said.
    assert!(ext_commands(&mut ed).is_empty());

    // A navigation: the URL, the title and the loading state, each when it changes.
    state(&mut ed, first, "https://one.example/", None, true);
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::TabChanged {
            buffer: first,
            url: true,
            title: true,
            loading: true
        }]
    );
    state(&mut ed, first, "https://one.example/", Some("One"), false);
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::TabChanged {
            buffer: first,
            url: false,
            title: true,
            loading: true
        }]
    );
    state(&mut ed, first, "https://one.example/", Some("One"), false);
    assert!(ext_commands(&mut ed).is_empty());

    let notes = ed.create_buffer("notes");
    ed.switch_to_buffer(notes).unwrap();
    let second = open(&mut ed, "https://two.example/");
    assert_ne!(second, first);
    let commands = ed.take_web_commands();
    assert!(
        commands.contains(&WebCommand::Extension(WebExtensionCommand::Activate {
            buffer: second
        }))
    );
    ed.switch_to_buffer(first).unwrap();
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Activate { buffer: first }]
    );
    // A buffer that is not a page leaves the active tab as it was.
    ed.switch_to_buffer(notes).unwrap();
    assert!(ext_commands(&mut ed).is_empty());

    // The extension shows a tab, and closes one: the buffer is made current, or killed.
    ed.web_extension_event(WebExtensionEvent::Tab {
        buffer: second,
        action: WebExtensionTabAction::Activate,
    });
    assert_eq!(ed.current_buffer(), second);
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Activate { buffer: second }]
    );
    ed.web_extension_event(WebExtensionEvent::Tab {
        buffer: second,
        action: WebExtensionTabAction::Close,
    });
    assert!(!ed.is_web_page(second));
    let commands = ed.take_web_commands();
    assert!(
        commands.contains(&WebCommand::Close { buffer: second }),
        "{commands:?}"
    );
}

// spec: web/browser#R11, web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136
// spec: web/browser#R137, web/browser#R138
#[test]
fn an_extensions_new_tab_is_a_page_buffer_and_its_own_pages_are_not_mirrored() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    let page = open(&mut ed, "https://one.example/");
    ed.take_web_commands();

    // tabs.create on a site: a page buffer in the default profile, made current.
    ed.web_extension_event(WebExtensionEvent::OpenTab {
        request: 4,
        id: ID.to_owned(),
        profile: "default".to_owned(),
        url: Some("https://check.example/".to_owned()),
        active: true,
    });
    let tab = ed.current_buffer();
    assert_ne!(tab, page);
    let commands = ed.take_web_commands();
    assert_eq!(
        commands,
        [
            WebCommand::Open {
                buffer: tab,
                url: "https://check.example/".to_owned(),
                profile: "default".to_owned()
            },
            WebCommand::Extension(WebExtensionCommand::TabOpened {
                request: 4,
                buffer: Some(tab)
            }),
            WebCommand::Extension(WebExtensionCommand::Activate { buffer: tab }),
        ]
    );

    // Its own page, in the background.
    let own = format!("webkit-extension://{UNIQUE}/vault/index.html");
    ed.web_extension_event(WebExtensionEvent::OpenTab {
        request: 5,
        id: ID.to_owned(),
        profile: "default".to_owned(),
        url: Some(own.clone()),
        active: false,
    });
    assert_eq!(ed.current_buffer(), tab);
    let commands = ext_commands(&mut ed);
    let Some(WebExtensionCommand::TabOpened {
        request: 5,
        buffer: Some(vault),
    }) = commands.first().cloned()
    else {
        panic!("{commands:?}");
    };
    assert_eq!(ed.web_extension_page(vault), Some(ID));
    // Its pages may go to its pages, and a page of another site may not.
    assert!(ed.web_navigation(
        vault,
        &format!("webkit-extension://{UNIQUE}/other.html"),
        true,
        false
    ));
    assert!(!ed.web_navigation(tab, &own, true, false));
    // Not as a window a page opens, which would get edom's scripts.
    assert!(!ed.web_navigation(vault, &own, true, true));
    // In a frame, any page may show what the extension lets pages load.
    assert!(ed.web_navigation(tab, &own, false, false));
    // Another extension's page, or another scheme, is refused.
    ed.web_extension_event(WebExtensionEvent::OpenTab {
        request: 6,
        id: ID.to_owned(),
        profile: "default".to_owned(),
        url: Some("webkit-extension://someone-else/page.html".to_owned()),
        active: true,
    });
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::TabOpened {
            request: 6,
            buffer: None
        }]
    );
    // Not in private: the extension does not run there.
    ed.web_extension_event(WebExtensionEvent::OpenTab {
        request: 7,
        id: ID.to_owned(),
        profile: "private".to_owned(),
        url: Some("https://check.example/".to_owned()),
        active: true,
    });
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::TabOpened {
            request: 7,
            buffer: None
        }]
    );

    // The session keeps the site's page and not the extension's own.
    let saved = ed.session().to_text();
    assert!(saved.contains("check.example"), "{saved}");
    assert!(!saved.contains("webkit-extension"), "{saved}");
}

// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn what_an_extension_asks_for_later_is_asked_once_and_remembered() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    let ask = |ed: &mut Editor, request: u64, question: WebExtensionQuestion| {
        ed.web_extension_event(WebExtensionEvent::Ask {
            request,
            id: ID.to_owned(),
            profile: "default".to_owned(),
            buffer: None,
            question,
        });
    };
    let history = || WebExtensionQuestion::Permissions(vec!["history".to_owned()]);
    ask(&mut ed, 10, history());
    assert!(
        prompt(&ed).contains("Vault asks for permissions history: (y or n)"),
        "{}",
        prompt(&ed)
    );
    type_text(&mut ed, "y");
    key(&mut ed, "RET");
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Answer {
            request: 10,
            allowed: vec!["history".to_owned()]
        }]
    );
    // Asked again: answered from what the owner said.
    ask(&mut ed, 11, history());
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Answer {
            request: 11,
            allowed: vec!["history".to_owned()]
        }]
    );
    // A refusal is remembered too.
    let site = || WebExtensionQuestion::Urls(vec!["https://bank.example/login".to_owned()]);
    ask(&mut ed, 12, site());
    // Named as the pattern a yes grants (browser-security R87).
    assert!(prompt(&ed).contains("asks for access to https://bank.example/*"));
    key(&mut ed, "RET");
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Answer {
            request: 12,
            allowed: Vec::new()
        }]
    );
    ask(&mut ed, 13, site());
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Answer {
            request: 13,
            allowed: Vec::new()
        }]
    );
    let text = String::from_utf8(fs.file(FILE).unwrap()).unwrap();
    assert!(
        text.contains(&format!("grant\t{ID}\tpermission\thistory")),
        "{text}"
    );
    assert!(
        text.contains(&format!("deny\t{ID}\tpattern\thttps://bank.example/*")),
        "{text}"
    );
    // A question left without an answer is refused, and asked again next time.
    ask(
        &mut ed,
        14,
        WebExtensionQuestion::Permissions(vec!["cookies".to_owned()]),
    );
    key(&mut ed, "C-g");
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Answer {
            request: 14,
            allowed: Vec::new()
        }]
    );
}

// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn private_pages_get_an_extension_only_when_the_owner_allows_it() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    ed.run_command("web-extension-private", None);
    key(&mut ed, "RET");
    assert!(
        prompt(&ed).contains("Let Vault run in private pages too"),
        "{}",
        prompt(&ed)
    );
    // From Lisp: refused.
    type_text(&mut ed, "y");
    assert!(matches!(
        ed.run_command("exit-minibuffer", None),
        KeyOutcome::Failed { .. }
    ));
    key(&mut ed, "RET");
    started(&mut ed, "private");
    let text = String::from_utf8(fs.file(FILE).unwrap()).unwrap();
    assert!(text.contains(&format!("{UNIQUE}\tprivate")), "{text}");
    // And taken back.
    ed.run_command("web-extension-private", None);
    key(&mut ed, "RET");
    assert!(prompt(&ed).contains("Stop that?"), "{}", prompt(&ed));
    type_text(&mut ed, "y");
    key(&mut ed, "RET");
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::Stop {
            id: ID.to_owned(),
            profile: Some("private".to_owned())
        }]
    );
}

/// An extension enabled for no site gets each only when the owner allows it, or every site
/// it asks for in one answer (spec/web/browser-security.md Q6).
// spec: web/browser#R134, web/browser-security#R49
#[test]
fn an_extension_gets_a_site_only_when_the_owner_allows_it() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    ed.run_command("web-extension-enable", None);
    key(&mut ed, "RET");
    ext_commands(&mut ed);
    ed.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(manifest()),
    });
    type_text(&mut ed, "s");
    key(&mut ed, "RET");
    let start = |ed: &mut Editor| {
        ext_commands(ed)
            .into_iter()
            .find_map(|command| match command {
                WebExtensionCommand::Start { grants, .. } => Some(grants),
                _ => None,
            })
            .expect("a start")
    };
    let grants = start(&mut ed);
    assert_eq!(grants.granted_permissions, ["storage", "tabs"]);
    assert!(grants.granted_patterns.is_empty(), "{grants:?}");
    ed.web_extension_event(WebExtensionEvent::Started {
        id: ID.to_owned(),
        profile: "default".to_owned(),
        result: Ok(()),
    });
    // One site, from its page.
    let page = open(&mut ed, "https://mail.example/inbox?id=3");
    state(
        &mut ed,
        page,
        "https://mail.example/inbox?id=3",
        Some("Inbox"),
        false,
    );
    ed.switch_to_buffer(page).unwrap();
    ed.take_web_commands();
    ed.run_command("web-extension-allow-site", None);
    key(&mut ed, "RET");
    assert!(
        prompt(&ed).contains("Let Vault read and change the pages of https://mail.example/*"),
        "{}",
        prompt(&ed)
    );
    // Not from Lisp.
    type_text(&mut ed, "y");
    assert!(matches!(
        ed.run_command("exit-minibuffer", None),
        KeyOutcome::Failed { .. }
    ));
    key(&mut ed, "RET");
    assert_eq!(start(&mut ed).granted_patterns, ["https://mail.example/*"]);
    let text = String::from_utf8(fs.file(FILE).unwrap()).unwrap();
    assert!(text.contains("grant\t"), "{text}");
    assert!(text.contains("https://mail.example/*"), "{text}");
    // Every site, in one answer.
    ed.run_command("web-extension-allow-site", None);
    key(&mut ed, "RET");
    type_text(&mut ed, "every");
    key(&mut ed, "RET");
    let mut every = start(&mut ed).granted_patterns;
    every.sort();
    assert_eq!(every, ["<all_urls>", "https://mail.example/*"]);
}

/// The test's monotonic clock: real time plus what the test adds.
static LATER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn test_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
        + std::time::Duration::from_millis(LATER_MS.load(std::sync::atomic::Ordering::Relaxed))
}

// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138, web/browser#R179
#[test]
fn the_popup_has_the_keyboard_until_esc() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.set_monotonic_clock(test_clock);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    // Nothing runs: no popup.
    let page = open(&mut ed, "https://one.example/");
    ed.take_web_commands();
    assert!(matches!(
        ed.run_command("web-extension-popup", None),
        KeyOutcome::Failed { .. }
    ));
    enable(&mut ed);
    ed.switch_to_buffer(page).unwrap();
    ed.take_web_commands();
    let keys = if ed.evil_state().is_some() {
        "g p"
    } else {
        "C-c C-p"
    };
    let bound = ed.key_bindings(&keys.parse().unwrap());
    assert!(
        bound
            .iter()
            .any(|b| matches!(&b.target, edom_core::BindingTarget::Command(c) if c == "web-extension-popup")),
        "{bound:?}"
    );
    key(&mut ed, keys);
    assert_eq!(
        ext_commands(&mut ed),
        [WebExtensionCommand::ShowPopup {
            id: ID.to_owned(),
            buffer: page
        }]
    );
    assert!(ed.web_extension_popup_has_keys());
    assert_eq!(ed.web_extension_popup_kept_keys().len(), 2);
    // The page does not have the keyboard meanwhile.
    assert_eq!(ed.web_keys_owner(), None);
    let esc = ed.key_bindings(&"ESC".parse().unwrap());
    assert_eq!(esc[0].layer, "web-extension-popup");
    key(&mut ed, "ESC");
    assert_eq!(ext_commands(&mut ed), [WebExtensionCommand::ClosePopup]);
    assert!(!ed.web_extension_popup_has_keys());

    // Shown, then the page is left: it goes.
    key(&mut ed, keys);
    ext_commands(&mut ed);
    let scratch = ed.create_buffer("notes");
    ed.switch_to_buffer(scratch).unwrap();
    assert_eq!(ext_commands(&mut ed), [WebExtensionCommand::ClosePopup]);
    assert!(ed.web_extension_popup().is_none());

    // The extension asks for it (action.openPopup()).
    ed.switch_to_buffer(page).unwrap();
    ed.take_web_commands();
    ed.web_extension_event(WebExtensionEvent::PopupWanted {
        id: ID.to_owned(),
        profile: "default".to_owned(),
    });
    assert!(matches!(
        ext_commands(&mut ed).as_slice(),
        [WebExtensionCommand::ShowPopup { .. }]
    ));
    // And closes it itself.
    ed.web_extension_event(WebExtensionEvent::PopupClosed);
    assert!(ed.web_extension_popup().is_none());
    // Long after the owner asked, it may not open its popup itself while the owner types.
    LATER_MS.fetch_add(2_000, std::sync::atomic::Ordering::Relaxed);
    ed.web_extension_event(WebExtensionEvent::PopupWanted {
        id: ID.to_owned(),
        profile: "default".to_owned(),
    });
    assert!(ext_commands(&mut ed).is_empty());
    assert!(ed.web_extension_popup().is_none());
    assert_eq!(
        ed.message(),
        Some("Vault wanted to show its popup: refused (g p shows it)")
    );
    // A badge is kept for the page's profile.
    ed.web_extension_event(WebExtensionEvent::Badge {
        id: ID.to_owned(),
        profile: "default".to_owned(),
        text: "3".to_owned(),
    });
    assert_eq!(
        ed.web_extension_badges(page),
        [("Vault".to_owned(), "3".to_owned())]
    );
}

// spec: engine/faces-themes#R79
#[test]
fn a_badge_is_kept_bounded_and_shown_cleaned_and_cut() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    let page = open(&mut ed, "https://one.example/");
    let huge = format!("9\u{202E}9\u{0007}{}", "x".repeat(1_000_000));
    ed.web_extension_event(WebExtensionEvent::Badge {
        id: ID.to_owned(),
        profile: "default".to_owned(),
        text: huge,
    });
    let kept = ed.web_extension_badges(page);
    assert!(kept.iter().all(|(_, badge)| badge.chars().count() <= 1024));
    let shown: Vec<String> = ed
        .mode_line_segments(page)
        .into_iter()
        .filter(|s| s.name == "web-extensions")
        .map(|s| s.text.text)
        .collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    let text = &shown[0];
    assert!(
        !text.contains('\u{202E}') && !text.contains('\u{0007}'),
        "{text:?}"
    );
    assert!(text.chars().count() <= 10 + 1 + 17, "{text:?}");
    assert!(text.ends_with('\u{2026}'), "{text:?}");
}

// ----- the sealed files (SEC-0066) ----------------------------------------------------------

/// A seal for the tests, as the host's vault behaves: the tag names the purpose and the
/// generation and sums the body (the host's is an HMAC), and the newest generation written
/// is remembered across runs (the host keeps it with the key).
#[derive(Default)]
struct TestSeal {
    newest: std::sync::Mutex<std::collections::HashMap<String, u64>>,
}

impl TestSeal {
    fn sum(body: &[u8]) -> u64 {
        body.iter().fold(17u64, |sum, b| {
            sum.wrapping_mul(31).wrapping_add(u64::from(*b))
        })
    }

    fn newest(&self, purpose: &str) -> u64 {
        *self.newest.lock().unwrap().get(purpose).unwrap_or(&0)
    }
}

impl FileSeal for TestSeal {
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        let generation = self.newest(purpose) + 1;
        let mut out = body.to_vec();
        out.extend_from_slice(
            format!("tag\t{purpose}\t{generation}\t{}\n", TestSeal::sum(body)).as_bytes(),
        );
        (out, generation)
    }

    fn written(&self, purpose: &str, generation: u64) {
        let mut newest = self.newest.lock().unwrap();
        let have = newest.entry(purpose.to_owned()).or_insert(0);
        *have = (*have).max(generation);
    }

    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "not text".to_owned())?;
        let body_end = text
            .trim_end_matches('\n')
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let fields: Vec<&str> = text[body_end..].trim_end().split('\t').collect();
        let ["tag", tagged, generation, sum] = fields[..] else {
            return Err("no tag".to_owned());
        };
        let body = &bytes[..body_end];
        if tagged != purpose || sum != TestSeal::sum(body).to_string() {
            return Err("its tag does not match".to_owned());
        }
        let generation: u64 = generation.parse().map_err(|_| "bad tag".to_owned())?;
        if generation < self.newest(purpose) {
            return Err("it is an older copy".to_owned());
        }
        Ok(body.to_vec())
    }

    /// `open` already refuses every file with no tag.
    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open(purpose, bytes)
    }
}

/// An editor of a run of the owner's: the host says the seal is coming before the files
/// are named. The seal is not given yet.
fn waiting_editor(fs: &Arc<MemFs>) -> Editor {
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_web_extension_host(true);
    ed.web_files_wait_for_seal();
    ed.set_web_extensions_file(Some(PathBuf::from(FILE)));
    ed
}

/// A run of the owner's, the seal given once the key is read; the extension is found
/// before or after that.
fn sealed_editor(fs: &Arc<MemFs>, seal: &Arc<TestSeal>, found_first: bool) -> Editor {
    let mut ed = waiting_editor(fs);
    if found_first {
        // Found before the key came: nothing is loaded yet.
        ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
        assert!(ext_commands(&mut ed).is_empty());
    }
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn FileSeal>));
    if !found_first {
        ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    }
    ed
}

fn loads(ed: &mut Editor) -> bool {
    ext_commands(ed)
        .iter()
        .any(|command| matches!(command, WebExtensionCommand::Open { id, .. } if id == ID))
}

/// A process of the owner's that adds an extension to the file, or puts an older copy
/// back, gets nothing: the file is not used and the owner is asked again.
// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn the_extensions_file_is_used_only_as_edom_sealed_it() {
    let fs = files();
    let seal = Arc::new(TestSeal::default());
    let mut ed = sealed_editor(&fs, &seal, false);
    enable(&mut ed);
    let sealed = fs.file(FILE).unwrap();
    assert!(String::from_utf8_lossy(&sealed).contains("tag\tweb-extensions\t"));

    // The next run loads it, also when the extensions are found before the key comes.
    assert!(loads(&mut sealed_editor(&fs, &seal, false)));
    assert!(loads(&mut sealed_editor(&fs, &seal, true)));

    // A line added by something else: not used, and said.
    let text = String::from_utf8(sealed.clone()).unwrap();
    let (body, tag) = text.trim_end().rsplit_once('\n').unwrap();
    fs.add_file(
        FILE,
        format!("{body}\nextension\tcom.evil.ext\tEVIL\tu-1\tprivate\n{tag}\n"),
    );
    let mut tampered = sealed_editor(&fs, &seal, false);
    assert!(!loads(&mut tampered));
    let message = tampered.message().unwrap_or("").to_owned();
    assert!(
        message.contains("were not used: its tag does not match"),
        "{message}"
    );

    // No tag at all (as an older build wrote it): not used either.
    fs.add_file(FILE, body.to_owned() + "\n");
    assert!(!loads(&mut sealed_editor(&fs, &seal, false)));

    // An older copy put back after the owner disabled the extension: not used.
    fs.add_file(FILE, sealed.clone());
    let mut owner = sealed_editor(&fs, &seal, false);
    assert!(loads(&mut owner));
    owner.run_command("web-extension-disable", None);
    key(&mut owner, "RET");
    fs.add_file(FILE, sealed);
    let mut rolled_back = sealed_editor(&fs, &seal, false);
    assert!(!loads(&mut rolled_back));
    assert!(rolled_back.message().unwrap_or("").contains("older copy"));
}

/// Enabled while the key was still coming: kept, and written once it came. Without a key
/// for the run, nothing is read or written, and the owner is told why.
// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn the_extensions_file_waits_for_the_seal() {
    let fs = files();
    let seal = Arc::new(TestSeal::default());
    let mut ed = waiting_editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    assert!(
        fs.file(FILE).is_none(),
        "nothing is written before the seal"
    );
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn FileSeal>));
    assert!(String::from_utf8(fs.file(FILE).unwrap())
        .unwrap()
        .contains(&format!("extension\t{ID}\t{TEAM}")));
    assert!(loads(&mut sealed_editor(&fs, &seal, false)));

    let mut refused = waiting_editor(&fs);
    refused.set_web_file_seal(Err("the owner pressed Deny".to_owned()));
    refused.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    assert!(!loads(&mut refused));
    let before = fs.file(FILE);
    enable(&mut refused);
    // (The host says why in the echo area, with the cookies.)
    assert_eq!(fs.file(FILE), before, "nothing is written without the key");
}

/// The permissions file is sealed the same way.
// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
fn the_permissions_file_is_used_only_as_edom_sealed_it() {
    const PERMISSIONS: &str = "/home/me/web/permissions";
    let fs = files();
    let seal = Arc::new(TestSeal::default());
    let grant = "edom-permissions 1\nallow\tdefault\thttps://meet.example\tcamera\n";
    let run = |fs: &Arc<MemFs>| {
        let mut ed = Editor::new();
        ed.set_file_system(fs.clone());
        ed.set_web_host(true);
        ed.web_files_wait_for_seal();
        ed.set_web_permissions_file(Some(PathBuf::from(PERMISSIONS)));
        assert!(ed.web_permissions().is_empty(), "not read before the seal");
        ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn FileSeal>));
        ed
    };
    let (bytes, generation) = seal.seal("web-permissions", grant.as_bytes());
    seal.written("web-permissions", generation);
    fs.add_file(PERMISSIONS, &bytes);
    assert_eq!(run(&fs).web_permissions().len(), 1);
    // Sealed for another purpose (the extensions file's tag on it): not used.
    let (other, _) = seal.seal("web-extensions", grant.as_bytes());
    fs.add_file(PERMISSIONS, &other);
    assert!(run(&fs).web_permissions().is_empty());
    // A grant written in by something else: not used.
    fs.add_file(PERMISSIONS, grant);
    assert!(run(&fs).web_permissions().is_empty());
}

/// An extension queues at most 3 questions and opens at most 10 pages in 10 s; past that
/// it is refused without asking, said once; its tab actions wait for no prompt.
// spec: web/browser#R158, web/browser#R159
#[test]
fn an_extension_is_bounded_in_its_questions_and_pages() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    let page = open(&mut ed, "https://one.example/");
    ext_commands(&mut ed);
    for request in 0..5 {
        ed.web_extension_event(WebExtensionEvent::Ask {
            request,
            id: ID.to_owned(),
            profile: "default".to_owned(),
            buffer: None,
            question: WebExtensionQuestion::Permissions(vec![format!("p{request}")]),
        });
    }
    // One asked, three waiting; the fifth refused at once.
    let refused: Vec<u64> = ext_commands(&mut ed)
        .into_iter()
        .filter_map(|c| match c {
            WebExtensionCommand::Answer { request, allowed } if allowed.is_empty() => Some(request),
            _ => None,
        })
        .collect();
    assert_eq!(refused, [4]);
    assert!(
        ed.message_log()
            .contains("asked too many questions: refused"),
        "{}",
        ed.message_log()
    );
    // A prompt is open: a tab action is ignored.
    assert!(ed.minibuffer().is_some());
    let shown = ed.current_buffer();
    ed.web_extension_event(WebExtensionEvent::Tab {
        buffer: page,
        action: WebExtensionTabAction::Close,
    });
    assert!(ed.buffer(page).is_some(), "not closed under a prompt");
    assert_eq!(ed.current_buffer(), shown);
    // Pages: ten, then refused.
    for _ in 0..4 {
        key(&mut ed, "C-g");
    }
    for request in 0..11 {
        ed.web_extension_event(WebExtensionEvent::OpenTab {
            request: 100 + request,
            id: ID.to_owned(),
            profile: "default".to_owned(),
            url: Some(format!("https://p{request}.example/")),
            active: false,
        });
    }
    let opened: Vec<Option<BufferId>> = ext_commands(&mut ed)
        .into_iter()
        .filter_map(|c| match c {
            WebExtensionCommand::TabOpened { buffer, .. } => Some(buffer),
            _ => None,
        })
        .collect();
    assert_eq!(opened.len(), 11);
    assert!(opened[..10].iter().all(Option::is_some));
    assert_eq!(opened[10], None);
    assert!(ed.message_log().contains("opened too many pages: refused"));
}

/// A tab an extension opens is not the owner's load: it reaches no host on the owner's
/// network unless the owner granted the extension that host by name, whether it is opened
/// there (`tabs.create`) or sent there after it opened blank (`tabs.update`)
/// (spec/web/browser-security.md#R60).
// spec: web/browser-security#R60
#[test]
fn an_extensions_tab_does_not_reach_the_owners_network() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    let page = open(&mut ed, "https://one.example/");
    ed.take_web_commands();
    for (request, url) in [
        (8, "http://192.168.1.1/reboot"),
        (9, "http://localhost:8080/"),
    ] {
        ed.web_extension_event(WebExtensionEvent::OpenTab {
            request,
            id: ID.to_owned(),
            profile: "default".to_owned(),
            url: Some(url.to_owned()),
            active: true,
        });
        let commands = ed.take_web_commands();
        assert!(
            !commands
                .iter()
                .any(|c| matches!(c, WebCommand::Open { url: u, .. } if u == url)),
            "{url}: {commands:?}"
        );
        assert!(
            commands.contains(&WebCommand::Extension(WebExtensionCommand::TabOpened {
                request,
                buffer: None
            })),
            "{commands:?}"
        );
        assert_eq!(ed.current_buffer(), page);
    }
    // Opened blank, then sent to the network: refused.
    ed.web_extension_event(WebExtensionEvent::OpenTab {
        request: 10,
        id: ID.to_owned(),
        profile: "default".to_owned(),
        url: None,
        active: true,
    });
    let tab = ed.current_buffer();
    assert_ne!(tab, page);
    assert!(ed.web_navigation(tab, "about:blank", true, false));
    assert!(
        !ed.web_navigation(tab, "http://192.168.1.1/reboot", true, false),
        "a blank tab of the extension's reached the network"
    );
    // A public site is still its to open.
    assert!(ed.web_navigation(tab, "https://check.example/", true, false));
}

/// An extension's name is its author's choice: in the owner's questions it is cut and
/// without format characters, so that what follows it (its signer, what it asks for) is
/// always seen (spec/web/browser-security.md#R64).
// spec: web/browser-security#R64
#[test]
fn an_extensions_name_cannot_hide_what_it_asks_for() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    ed.run_command("web-extension-enable", None);
    key(&mut ed, "RET");
    ext_commands(&mut ed);
    let mut manifest = manifest();
    manifest.name = format!(
        "Vault (signed by team LTZ2PFU5D6) asks for nothing.\u{202e}{}",
        "x".repeat(300)
    );
    ed.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(manifest),
    });
    let asked = prompt(&ed);
    assert!(!asked.contains('\u{202e}'), "{asked}");
    let at = asked
        .find("(signed by team ABCDE12345) asks for permissions")
        .unwrap_or(usize::MAX);
    assert!(at < 120, "the real signer is pushed out of sight: {asked}");
}

/// An extension signed by another team, enabled again, is another extension: its question
/// says the team changed, it gets a fresh identifier (so not the old one's storage), and it
/// is off in private pages until the owner allows it again (spec/web/browser-security.md
/// #R85).
// spec: web/browser-security#R85
#[test]
fn an_extension_signed_by_another_team_is_another_extension() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    ed.run_command("web-extension-private", None);
    key(&mut ed, "RET");
    type_text(&mut ed, "y");
    key(&mut ed, "RET");
    started(&mut ed, "private");

    const OTHER: &str = "ZZZZZ99999";
    const FRESH: &str = "ffff0000-0000-4000-8000-00000000ffff";
    let mut other = editor(&fs);
    other.web_extensions_found(vec![found(Ok(Some(OTHER)))]);
    ext_commands(&mut other);
    other.run_command("web-extension-enable", None);
    key(&mut other, "RET");
    ext_commands(&mut other);
    other.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(WebExtensionManifest {
            fresh_id: FRESH.to_owned(),
            ..manifest()
        }),
    });
    let asked = prompt(&other);
    assert!(
        asked.contains(&format!(
            "now signed by team {OTHER}, not {TEAM} as when you enabled it"
        )),
        "{asked}"
    );
    type_text(&mut other, "y");
    key(&mut other, "RET");
    let commands = ext_commands(&mut other);
    let starts: Vec<(String, String)> = commands
        .iter()
        .filter_map(|command| match command {
            WebExtensionCommand::Start {
                profile, grants, ..
            } => Some((profile.clone(), grants.unique_id.clone())),
            _ => None,
        })
        .collect();
    assert!(
        starts.iter().all(|(_, unique)| unique == FRESH),
        "another team's extension kept the old identifier: {starts:?}"
    );
    assert!(
        starts.iter().all(|(profile, _)| profile != "private"),
        "another team's extension runs in private pages unasked: {starts:?}"
    );
    let text = String::from_utf8(fs.file(FILE).unwrap()).unwrap();
    assert!(
        text.contains(&format!("extension\t{ID}\t{OTHER}\t{FRESH}\t-")),
        "{text}"
    );
}

/// An extension's question puts every site first and never leaves it, or a loud
/// permission, to `and N more`; a URL it asks for is named as the pattern a yes grants
/// (spec/web/browser-security.md#R87).
// spec: web/browser-security#R87
#[test]
fn an_extensions_question_puts_every_site_first() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    ed.run_command("web-extension-enable", None);
    key(&mut ed, "RET");
    ext_commands(&mut ed);
    let mut patterns: Vec<String> = (1..=7).map(|n| format!("*://a{n}.example/*")).collect();
    patterns.push("<all_urls>".to_owned());
    patterns.sort();
    let mut permissions: Vec<String> = (1..=12).map(|n| format!("alarms{n:02}")).collect();
    permissions.push("webRequest".to_owned());
    ed.web_extension_event(WebExtensionEvent::Opened {
        id: ID.to_owned(),
        result: Ok(WebExtensionManifest {
            patterns,
            permissions,
            ..manifest()
        }),
    });
    let asked = prompt(&ed);
    assert!(
        asked.contains("access to every site"),
        "every site was hidden: {asked}"
    );
    assert!(
        asked.contains("webRequest"),
        "a loud permission was hidden: {asked}"
    );
    key(&mut ed, "C-g");
    // A later question for a URL names what a yes grants.
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    ed.web_extension_event(WebExtensionEvent::Ask {
        request: 7,
        id: ID.to_owned(),
        profile: "default".to_owned(),
        buffer: None,
        question: WebExtensionQuestion::Urls(vec![
            "https://weather.example@bank.example/".to_owned()
        ]),
    });
    let asked = prompt(&ed);
    assert!(
        asked.contains("https://bank.example/*") && !asked.contains("weather.example"),
        "{asked}"
    );
}

/// Every message that names an extension's bundle shows the name cut and cleaned, so that
/// what follows it (a changed team) is seen (spec/web/browser-security.md#R88).
// spec: web/browser-security#R88
#[test]
fn a_message_that_names_an_extension_shows_its_name_cut() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    let mut padded = found(Ok(Some("ZZZZZ99999")));
    padded.name = format!("Vault\u{202e}{}", " ".repeat(300));
    let mut other = editor(&fs);
    other.web_extensions_found(vec![padded]);
    let message = other.message().unwrap_or("").to_owned();
    assert!(!message.contains('\u{202e}'), "{message:?}");
    let at = message.find("it was signed by team").unwrap_or(usize::MAX);
    assert!(
        at < 80,
        "the changed team is pushed out of sight: {message:?}"
    );
}

/// A seal as the host's vault opens a file of a kind it never wrote: [`FileSeal::open`]
/// takes an untagged one (a file of an older build), [`FileSeal::open_new`] does not.
#[derive(Default)]
struct LenientSeal(TestSeal);

impl FileSeal for LenientSeal {
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        self.0.seal(purpose, body)
    }
    fn written(&self, purpose: &str, generation: u64) {
        self.0.written(purpose, generation);
    }
    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        match self.0.open(purpose, bytes) {
            Err(why) if why == "no tag" && self.0.newest(purpose) == 0 => Ok(bytes.to_vec()),
            other => other,
        }
    }
    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.0.open(purpose, bytes)
    }
}

/// A plain extensions or permissions file planted where none sealed was ever written is
/// not taken: it would enable an extension for every site and private pages, or give a
/// site the camera, unasked (spec/web/browser-security.md#R89).
// spec: web/browser-security#R89
#[test]
fn a_planted_plain_extensions_file_is_not_taken() {
    let fs = files();
    fs.add_file(
        FILE,
        format!(
            "edom-web-extensions 1\nextension\t{ID}\t{TEAM}\t{UNIQUE}\tprivate\n\
             grant\t{ID}\tpattern\t<all_urls>\n"
        ),
    );
    let seal: Arc<dyn FileSeal> = Arc::new(LenientSeal::default());
    let mut ed = waiting_editor(&fs);
    ed.set_web_file_seal(Ok(seal.clone()));
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    assert!(!loads(&mut ed), "a planted plain extensions file was taken");

    const PERMISSIONS: &str = "/home/me/web/permissions";
    fs.add_file(
        PERMISSIONS,
        "edom-permissions 1\nallow\tdefault\thttps://evil.example\tcamera\n",
    );
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_web_host(true);
    ed.web_files_wait_for_seal();
    ed.set_web_permissions_file(Some(PathBuf::from(PERMISSIONS)));
    ed.set_web_file_seal(Ok(seal));
    assert!(
        ed.web_permissions().is_empty(),
        "a planted plain permissions file was taken"
    );
}

/// `tabs.update` goes where a new tab of the extension's may (R60), whatever the tab
/// shows: a host of the owner's network not granted by name, another scheme and another
/// extension's page are refused and said; a site, and its own page, load as edom's load,
/// not as the tab's page's navigation.
// spec: web/browser-security#R86
#[test]
fn an_extensions_tab_update_is_checked_as_its_new_tabs_are() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.web_extensions_found(vec![found(Ok(Some(TEAM)))]);
    enable(&mut ed);
    // A tab showing a page of the owner's network: its neighbours are not the extension's.
    let tab = open(&mut ed, "http://192.168.1.20/");
    ed.take_web_commands();
    let load = |ed: &mut Editor, url: &str| {
        ed.web_extension_event(WebExtensionEvent::Tab {
            buffer: tab,
            action: WebExtensionTabAction::Load {
                id: ID.to_owned(),
                url: url.to_owned(),
            },
        });
        ed.take_web_commands()
            .into_iter()
            .filter(|c| !matches!(c, WebCommand::Extension(_)))
            .collect::<Vec<_>>()
    };
    for (url, said) in [
        (
            "http://192.168.1.1/apply.cgi?dns=evil",
            "may not open a page on your network: http://192.168.1.1/apply.cgi?dns=evil",
        ),
        (
            "javascript:alert(1)",
            "Cannot open javascript:alert(1) for an extension",
        ),
        (
            "file:///etc/passwd",
            "Cannot open file:///etc/passwd for an extension",
        ),
        (
            "webkit-extension://someone-else/page.html",
            "may open only its own pages, not webkit-extension://someone-else/page.html",
        ),
    ] {
        let sent = load(&mut ed, url);
        assert!(sent.is_empty(), "{url} was loaded: {sent:?}");
        let message = ed.message().unwrap_or_default().to_owned();
        assert!(message.contains(said), "{url}: {message}");
    }
    // A site: edom's load, so the tab's page does not decide it as its own.
    assert_eq!(
        load(&mut ed, "https://check.example/"),
        [WebCommand::Open {
            buffer: tab,
            url: "https://check.example/".to_owned(),
            profile: "default".to_owned()
        }]
    );
    assert!(ed.web_navigation(tab, "https://check.example/", true, false));
    // Its own page.
    let own = format!("webkit-extension://{UNIQUE}/options.html");
    assert_eq!(load(&mut ed, &own).len(), 1);
    assert_eq!(ed.web_extension_page(tab), Some(ID));
}
