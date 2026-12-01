//! The blocker without a host and without the network: the test plays the host, a
//! [`MemNet`] serves the filter lists and a [`MemFs`] is the disk. The filters are written
//! for these tests.

use edom_example_config as example_config;

use std::path::Path;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BlockerStatus, Editor, KeyChord, KeyOutcome, MemFs, MemNet, NetError, NetErrorKind, RuleList,
    RuleListEvent, RuleListState, Value, WebCommand, BLOCKER_BUFFER, DEFAULT_BLOCKER_LISTS,
};

const DIR: &str = "/data/edom/blocker";
const ADS: &str = "https://lists.test/ads.txt";
const PRIVACY: &str = "https://lists.test/privacy.txt";
const ADS_TEXT: &str = "[Adblock Plus 2.0]\n! Title: test ads\n||ads.example^\n##.ad-banner\n\
                        ||ads.example/x$redirect=noop.js\n";
const PRIVACY_TEXT: &str = "||tracker.example^$third-party\n@@||tracker.example/ok.js$script\n";
const WAIT: Duration = Duration::from_secs(20);

fn disk() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.add_dir("/data");
    fs
}

fn network() -> Arc<MemNet> {
    let net = Arc::new(MemNet::new());
    net.serve(ADS, "text/plain", ADS_TEXT);
    net.serve(PRIVACY, "text/plain; charset=utf-8", PRIVACY_TEXT);
    net
}

/// An editor whose host shows web pages, with the waker's channel.
fn editor(fs: &Arc<MemFs>, net: &Arc<MemNet>) -> (Editor, Receiver<()>) {
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    ed.set_fetcher(net.clone());
    ed.set_web_host(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    (ed, woken)
}

/// Wait until the blocker's thread has nothing under way.
fn settle(ed: &mut Editor, woken: &Receiver<()>) {
    let started = Instant::now();
    while ed.blocker_status().working {
        let _ = woken.recv_timeout(Duration::from_millis(50));
        ed.poll_background();
        assert!(started.elapsed() < WAIT, "the blocker did not finish");
    }
}

fn ran(outcome: &KeyOutcome) -> bool {
    matches!(outcome, KeyOutcome::Ran { .. })
}

/// The rule lists the host was last given, if it was given any.
fn rule_lists(ed: &mut Editor) -> Option<Vec<RuleList>> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::SetRuleLists { lists } => Some(lists),
            _ => None,
        })
        .next_back()
}

/// Answer as a host that compiled every list.
fn compile(ed: &mut Editor, lists: &[RuleList], cached: bool) {
    for list in lists {
        ed.web_rule_list_event(
            &list.id,
            RuleListEvent::Ready {
                cached,
                took: Duration::from_millis(3),
            },
        );
    }
}

/// Wait for the settings file to hold `text`: it is written by the blocker's thread.
fn wait_for_state(fs: &MemFs, text: &str) -> String {
    let started = Instant::now();
    loop {
        let state = fs
            .file(Path::new(DIR).join("state.sexp"))
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .unwrap_or_default();
        if state.contains(text) {
            return state;
        }
        assert!(
            started.elapsed() < WAIT,
            "the settings never held {text}: {state}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Start an editor on `fs` and `net` with the two test lists and let the blocker finish.
fn started(fs: &Arc<MemFs>, net: &Arc<MemNet>) -> (Editor, Receiver<()>, Vec<RuleList>) {
    let (mut ed, woken) = editor(fs, net);
    ed.set_blocker_lists(vec![ADS.to_owned(), PRIVACY.to_owned()])
        .unwrap();
    ed.set_blocker_dir(Some(DIR.into()));
    settle(&mut ed, &woken);
    let lists = rule_lists(&mut ed).expect("the host is given rule lists");
    (ed, woken, lists)
}

fn list_status<'a>(status: &'a BlockerStatus, url: &str) -> &'a edom_core::BlockerList {
    status
        .lists
        .iter()
        .find(|list| list.url == url)
        .expect("the list is known")
}

// spec: web/browser#R116, web/browser#R118
#[test]
fn the_first_run_fetches_the_lists_converts_them_and_gives_the_host_the_rules() {
    let (fs, net) = (disk(), network());
    let (mut ed, _woken, lists) = started(&fs, &net);

    let mut fetched = net.fetched();
    fetched.sort();
    assert_eq!(fetched, [ADS, PRIVACY]);
    // One list of hiding rules, one of blocking rules.
    assert_eq!(lists.len(), 2);
    assert!(lists[0].json.contains(".ad-banner"));
    assert!(lists[1].json.contains("ads\\\\.example"));
    assert!(lists[1].json.contains("tracker\\\\.example"));
    assert!(lists[1].json.contains("ignore-previous-rules"));
    assert!(lists
        .iter()
        .all(|list| list.id.starts_with("edom-blocker-")));

    let status = ed.blocker_status();
    assert!(status.enabled && !status.working);
    assert!(!status.ready(), "the host has not answered");
    assert!(status.line().contains("compiling"), "{}", status.line());
    let ads = list_status(&status, ADS);
    assert!(ads.fetched_at.is_some() && ads.error.is_none());
    let stats = ads.stats.as_ref().unwrap();
    assert_eq!((stats.filters, stats.network, stats.cosmetic), (3, 1, 1));
    assert_eq!(stats.skipped, [("option redirect", 1)]);
    assert_eq!(
        list_status(&status, PRIVACY)
            .stats
            .as_ref()
            .unwrap()
            .network,
        2
    );

    compile(&mut ed, &lists, false);
    let status = ed.blocker_status();
    assert!(status.ready());
    assert_eq!(
        status.line(),
        "on, 2 of 2 lists, 4 rules, compiled",
        "{status:?}"
    );
    assert_eq!(
        status.rule_lists[0].state,
        RuleListState::Ready {
            cached: false,
            took: Duration::from_millis(3)
        }
    );

    // The copies and the settings are on the disk, below the blocker's directory only.
    let state = wait_for_state(&fs, PRIVACY);
    assert!(state.contains("(enabled #t)"), "{state}");
    let files = fs.files();
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.iter().all(|path| path.starts_with(DIR)));
    let copies: Vec<String> = files
        .iter()
        .filter(|path| path.starts_with(Path::new(DIR).join("lists")))
        .map(|path| String::from_utf8(fs.file(path).unwrap()).unwrap())
        .collect();
    assert!(copies.contains(&ADS_TEXT.to_owned()));
    assert!(copies.contains(&PRIVACY_TEXT.to_owned()));
}

// spec: web/browser#R124
#[test]
fn the_second_run_uses_the_copies_and_the_same_rule_lists() {
    let (fs, net) = (disk(), network());
    let (_ed, _woken, first) = started(&fs, &net);
    wait_for_state(&fs, "(fetched (");

    // Nothing is served: a fetch would fail, and would be counted.
    let offline = Arc::new(MemNet::new());
    let (mut ed, woken) = editor(&fs, &offline);
    assert_eq!(ed.blocker_lists(), DEFAULT_BLOCKER_LISTS);
    ed.set_blocker_dir(Some(DIR.into()));
    assert_eq!(
        ed.blocker_lists(),
        [ADS, PRIVACY],
        "the lists are remembered"
    );
    settle(&mut ed, &woken);
    assert_eq!(offline.fetches(), 0);
    let second = rule_lists(&mut ed).expect("rule lists");
    // The same ids: the host finds the lists compiled.
    assert_eq!(
        second.iter().map(|list| &list.id).collect::<Vec<_>>(),
        first.iter().map(|list| &list.id).collect::<Vec<_>>()
    );
    compile(&mut ed, &second, true);
    let status = ed.blocker_status();
    assert!(status.ready());
    assert!(list_status(&status, ADS).error.is_none());
    assert!(ed
        .blocker_report(ed.current_buffer())
        .contains("compiled earlier"));
}

// spec: web/browser#R116, web/browser#R118
#[test]
fn an_old_copy_is_fetched_again_and_kept_if_that_fails() {
    let (fs, net) = (disk(), network());
    let (_ed, _woken, first) = started(&fs, &net);
    let state = wait_for_state(&fs, "(fetched (");

    // The ads list has changed and the privacy list's server is down.
    let later = Arc::new(MemNet::new());
    later.serve(ADS, "text/plain", "||ads.example^\n||more-ads.example^\n");
    later.fail(
        PRIVACY,
        NetError::new(NetErrorKind::Failed, "the server is down"),
    );
    let (mut ed, woken) = editor(&fs, &later);
    ed.set_blocker_max_age(Duration::ZERO);
    ed.set_blocker_dir(Some(DIR.into()));
    settle(&mut ed, &woken);
    assert_eq!(later.fetches(), 2);
    let lists = rule_lists(&mut ed).expect("rule lists");
    assert_eq!(lists.len(), 1, "the new ads list hides nothing");
    assert!(lists[0].json.contains("more-ads"));
    assert!(
        lists[0].json.contains("tracker\\\\.example"),
        "the old copy of the privacy list is still in use"
    );
    assert_ne!(lists[0].id, first[1].id);
    let status = ed.blocker_status();
    let privacy = list_status(&status, PRIVACY);
    assert_eq!(privacy.error.as_deref(), Some("the server is down"));
    assert!(privacy.fetched_at.is_some() && privacy.stats.is_some());
    assert!(ed
        .blocker_report(ed.current_buffer())
        .contains("the last fetch failed: the server is down"));
    // What the server sends in place of a list is not taken for one.
    let broken = Arc::new(MemNet::new());
    broken.serve(ADS, "text/html", "<html><body>Sign in</body></html>");
    broken.serve(PRIVACY, "text/plain", PRIVACY_TEXT);
    let (mut ed, woken) = editor(&fs, &broken);
    ed.set_blocker_max_age(Duration::ZERO);
    ed.set_blocker_dir(Some(DIR.into()));
    settle(&mut ed, &woken);
    let status = ed.blocker_status();
    assert!(list_status(&status, ADS)
        .error
        .as_ref()
        .is_some_and(|error| error.contains("did not answer with a filter list")));
    assert!(rule_lists(&mut ed).unwrap()[0].json.contains("more-ads"));
    drop(state);
}

// spec: web/browser#R116, web/browser#R118
#[test]
fn a_fresh_copy_is_not_fetched_but_update_fetches_everything() {
    let (fs, net) = (disk(), network());
    let (mut ed, woken, lists) = started(&fs, &net);
    compile(&mut ed, &lists, false);
    assert_eq!(net.fetches(), 2);
    // Looking again, the copies are young.
    assert!(ed.blocker_refresh(false));
    settle(&mut ed, &woken);
    assert_eq!(net.fetches(), 2);
    assert_eq!(
        rule_lists(&mut ed),
        None,
        "the host has these rule lists already"
    );
    assert!(ed.blocker_status().ready());

    net.serve(ADS, "text/plain", "||ads.example^\n||new.example^\n");
    assert!(ran(&ed.run_command("blocker-update", None)));
    assert!(ed.message().unwrap().contains("fetching"));
    settle(&mut ed, &woken);
    assert_eq!(net.fetches(), 4);
    let lists = rule_lists(&mut ed).expect("new rule lists");
    assert!(lists
        .iter()
        .any(|list| list.json.contains("new\\\\.example")));
    compile(&mut ed, &lists, false);
    assert!(
        ed.message()
            .unwrap()
            .starts_with("Blocker: on, 2 of 2 lists"),
        "{:?}",
        ed.message()
    );
}

// spec: web/browser#R119
#[test]
fn a_list_brings_the_lists_it_includes() {
    let (fs, net) = (disk(), Arc::new(MemNet::new()));
    net.serve(
        ADS,
        "text/plain",
        "||main.example^\n!#include part-2026.txt\n!#if env_mobile\n!#include mobile.txt\n!#endif\n",
    );
    net.serve(
        "https://lists.test/part-2026.txt",
        "text/plain",
        "||part.example^\n",
    );
    let (mut ed, woken) = editor(&fs, &net);
    ed.set_blocker_lists(vec![ADS.to_owned()]).unwrap();
    ed.set_blocker_dir(Some(DIR.into()));
    settle(&mut ed, &woken);
    assert_eq!(net.fetches(), 2, "{:?}", net.fetched());
    let lists = rule_lists(&mut ed).unwrap();
    assert!(
        lists[0].json.contains("main\\\\.example") && lists[0].json.contains("part\\\\.example")
    );
    assert_eq!(
        ed.blocker_status().lists[0].stats.as_ref().unwrap().network,
        2
    );

    // If a part cannot be had the list is not complete, and is not taken.
    let (fs, net) = (disk(), Arc::new(MemNet::new()));
    net.serve(ADS, "text/plain", "||main.example^\n!#include gone.txt\n");
    let (mut ed, woken) = editor(&fs, &net);
    ed.set_blocker_lists(vec![ADS.to_owned()]).unwrap();
    ed.set_blocker_dir(Some(DIR.into()));
    settle(&mut ed, &woken);
    let status = ed.blocker_status();
    assert!(status.lists[0].error.is_some() && status.lists[0].stats.is_none());
    assert_eq!(rule_lists(&mut ed), None);
    assert_eq!(status.line(), "on, 0 of 1 lists, 0 rules, no rules");
}

#[test]
fn nothing_waits_for_a_slow_list() {
    let (fs, net) = (disk(), network());
    net.hold(ADS);
    let (mut ed, woken) = editor(&fs, &net);
    ed.set_blocker_lists(vec![ADS.to_owned(), PRIVACY.to_owned()])
        .unwrap();
    let begun = Instant::now();
    ed.set_blocker_dir(Some(DIR.into()));
    let returned = begun.elapsed();
    edom_test_support::timing_assert!(returned < Duration::from_millis(100), "{returned:?}");
    assert!(ed.blocker_status().working);

    // While the list's server says nothing, every call returns at once.
    let mut slowest = Duration::ZERO;
    let mut typed = 0;
    while begun.elapsed() < Duration::from_millis(300) {
        let key = Instant::now();
        ed.handle_key(KeyChord::char('k'));
        ed.poll_background();
        let _ = ed.blocker_status();
        let _ = ed.blocker_applies("https://news.example/");
        slowest = slowest.max(key.elapsed());
        typed += 1;
    }
    edom_test_support::timing_assert!(typed > 50, "{typed} keys");
    edom_test_support::timing_assert!(
        slowest < Duration::from_millis(50),
        "slowest key {slowest:?}"
    );
    assert_eq!(ed.text().len(), typed);
    assert!(ed.blocker_status().working);
    assert_eq!(rule_lists(&mut ed), None);
    // Commands that change the blocker do not wait either.
    let command = Instant::now();
    assert!(ran(&ed.run_command("blocker-status", None)));
    ed.set_blocker_allowed("https://shop.example/", true)
        .unwrap();
    edom_test_support::timing_assert!(
        command.elapsed() < Duration::from_millis(100),
        "the commands took {:?}",
        command.elapsed()
    );
    assert!(ed.message().unwrap().contains("fetching and converting"));

    net.release(ADS);
    woken
        .recv_timeout(WAIT)
        .expect("woken when the lists are ready");
    settle(&mut ed, &woken);
    assert_eq!(rule_lists(&mut ed).map(|lists| lists.len()), Some(2));
}

// spec: web/browser#R127, web/browser#R128
#[test]
fn the_allowlist_decides_per_site_and_is_remembered() {
    let (fs, net) = (disk(), network());
    let (mut ed, _woken, _lists) = started(&fs, &net);
    assert!(ed.blocker_applies("https://www.shop.example/cart"));
    assert_eq!(
        ed.set_blocker_allowed("https://www.shop.example/cart", true)
            .unwrap(),
        "shop.example"
    );
    for (url, applies) in [
        ("https://www.shop.example/cart", false),
        ("https://shop.example/", false),
        ("http://pay.shop.example:8080/x", false),
        ("https://notshop.example/", true),
        ("https://shop.example.evil.test/", true),
        ("https://news.example/", true),
    ] {
        assert_eq!(ed.blocker_applies(url), applies, "{url}");
    }
    assert_eq!(ed.blocker_allowed(), ["shop.example"]);
    wait_for_state(&fs, "(allowed \"shop.example\")");

    // The next run knows.
    let (mut ed, _woken, _lists) = started(&fs, &net);
    assert!(!ed.blocker_applies("https://shop.example/"));
    ed.set_blocker_allowed("https://shop.example/", false)
        .unwrap();
    assert!(ed.blocker_applies("https://shop.example/"));
    wait_for_state(&fs, "(allowed)");
    assert!(ed.set_blocker_allowed("about:blank", true).is_err());
}

// spec: web/browser#R127, web/browser#R128, web/browser#R130, web/browser#R143
#[test]
fn the_site_command_toggles_the_allowlist_and_reloads_the_page() {
    let (fs, net) = (disk(), network());
    let (mut ed, _woken, lists) = started(&fs, &net);
    compile(&mut ed, &lists, false);
    let page = ed.browse("https://www.shop.example/cart").unwrap();
    ed.take_web_commands();
    assert!(ed
        .blocker_report(page)
        .contains("This page (https://www.shop.example/cart): blocked"));
    assert_eq!(ed.blocker_mode_line(page), Some("blocking"));

    assert!(ran(&ed.run_command("blocker-toggle-site", None)));
    assert_eq!(ed.message(), Some("Blocker off for shop.example"));
    assert_eq!(ed.blocker_mode_line(page), Some("blocker off here"));
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Reload { buffer: page }]
    );
    assert!(!ed.blocker_applies("https://www.shop.example/cart"));
    assert!(ed
        .blocker_report(page)
        .contains("not blocked: the site is on the allowlist"));

    assert!(ran(&ed.run_command("blocker-toggle-site", None)));
    assert_eq!(ed.message(), Some("Blocker on for shop.example"));
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Reload { buffer: page }]
    );
    assert!(ed.blocker_applies("https://www.shop.example/cart"));

    // Not in a buffer that shows no web page.
    let scratch = ed.create_buffer("notes");
    ed.switch_to_buffer(scratch).unwrap();
    assert_eq!(ed.blocker_mode_line(scratch), None);
    assert!(matches!(
        ed.run_command("blocker-toggle-site", None),
        KeyOutcome::Failed { .. }
    ));
    // The keys: evil's normal state on a page, and the leader map.
    ed.switch_to_buffer(page).unwrap();
    ed.set_evil(true);
    let describe = |ed: &Editor, keys: &str| {
        ed.describe_key(&keys.parse().unwrap())
            .map(|description| description.command)
    };
    assert_eq!(describe(&ed, "g b").as_deref(), Some("blocker-toggle-site"));
    assert_eq!(describe(&ed, "g B").as_deref(), Some("blocker-status"));
    assert_eq!(describe(&ed, "SPC c t b").as_deref(), Some("blocker-mode"));
    assert_eq!(
        describe(&ed, "SPC c t B").as_deref(),
        Some("blocker-toggle-site")
    );
    assert_eq!(describe(&ed, "SPC h b").as_deref(), Some("blocker-status"));
    ed.set_evil(false);
    assert_eq!(
        describe(&ed, "C-c C-b t").as_deref(),
        Some("blocker-toggle-site")
    );
    assert_eq!(describe(&ed, "C-c C-b m").as_deref(), Some("blocker-mode"));
    assert_eq!(
        describe(&ed, "C-c C-b u").as_deref(),
        Some("blocker-update")
    );
    assert_eq!(
        describe(&ed, "C-c C-b s").as_deref(),
        Some("blocker-status")
    );
}

// spec: web/browser#R130, web/browser#R143
#[test]
fn the_mode_line_says_what_the_blocker_does_for_the_page() {
    let (fs, net) = (disk(), network());
    let (mut ed, _woken, lists) = started(&fs, &net);
    let page = ed.browse("https://news.example/").unwrap();
    ed.take_web_commands();
    assert_eq!(ed.blocker_mode_line(page), Some("blocker starting"));
    compile(&mut ed, &lists, false);
    assert_eq!(ed.blocker_mode_line(page), Some("blocking"));
    // The segment is drawn with the rest of the mode line; a click on it reports.
    assert_eq!(
        ed.mode_line_segment_command(page, "blocker", 0),
        Some(("blocker-status".to_owned(), None))
    );
    ed.set_blocker_enabled(false);
    assert_eq!(ed.blocker_mode_line(page), Some("blocker off"));
}

// spec: web/browser#R129
#[test]
fn the_switch_takes_the_rules_away_and_brings_them_back() {
    let (fs, net) = (disk(), network());
    let (mut ed, woken, lists) = started(&fs, &net);
    compile(&mut ed, &lists, false);

    assert!(ran(&ed.run_command("blocker-mode", None)));
    assert_eq!(ed.message(), Some("Blocker off"));
    assert!(!ed.blocker_enabled());
    assert_eq!(
        rule_lists(&mut ed),
        Some(Vec::new()),
        "the host drops its rules"
    );
    assert!(!ed.blocker_applies("https://news.example/"));
    assert_eq!(ed.blocker_status().line(), "off");
    assert!(!ed.blocker_refresh(true), "off, nothing is fetched");
    assert!(matches!(
        ed.run_command("blocker-update", None),
        KeyOutcome::Failed { .. }
    ));
    wait_for_state(&fs, "(enabled #f)");

    // The next run stays off and fetches nothing.
    let quiet = Arc::new(MemNet::new());
    let (mut off, _woken) = editor(&fs, &quiet);
    off.set_blocker_dir(Some(DIR.into()));
    assert!(!off.blocker_enabled() && !off.blocker_status().working);
    assert_eq!(quiet.fetches(), 0);
    assert_eq!(rule_lists(&mut off), None);

    assert!(ran(&ed.run_command("blocker-mode", None)));
    assert!(ed.blocker_enabled());
    settle(&mut ed, &woken);
    let again = rule_lists(&mut ed).expect("the rules come back");
    assert_eq!(again.len(), lists.len());
    assert_eq!(again[0].id, lists[0].id);
    compile(&mut ed, &again, true);
    assert!(ed.blocker_applies("https://news.example/"));
    assert!(
        ed.message().unwrap().ends_with("compiled"),
        "{:?}",
        ed.message()
    );
    wait_for_state(&fs, "(enabled #t)");
}

// spec: web/browser#R125
#[test]
fn a_result_that_is_no_longer_wanted_is_dropped() {
    let (fs, net) = (disk(), network());
    net.hold(ADS);
    let (mut ed, woken) = editor(&fs, &net);
    ed.set_blocker_lists(vec![ADS.to_owned()]).unwrap();
    ed.set_blocker_dir(Some(DIR.into()));
    // Switched off while the fetch is under way.
    ed.set_blocker_enabled(false);
    assert!(!ed.blocker_status().working);
    net.release(ADS);
    woken.recv_timeout(WAIT).expect("the fetch ends");
    ed.poll_background();
    let commands = ed.take_web_commands();
    assert_eq!(commands, [WebCommand::SetRuleLists { lists: Vec::new() }]);
    assert!(ed.blocker_status().rule_lists.is_empty());
}

// spec: web/browser#R116, web/browser#R118
#[test]
fn without_a_directory_or_a_host_with_web_views_the_blocker_does_nothing() {
    let (fs, net) = (disk(), network());
    // No directory: `--no-blocker`, or a scripted run.
    let (mut ed, _woken) = editor(&fs, &net);
    ed.set_blocker_lists(vec![ADS.to_owned()]).unwrap();
    assert!(!ed.blocker_refresh(true));
    assert!(!ed.blocker_applies("https://news.example/"));
    assert!(ed.blocker_status().line().starts_with("off for this run"));
    for command in ["blocker-mode", "blocker-update", "blocker-toggle-site"] {
        assert!(
            matches!(ed.run_command(command, None), KeyOutcome::Failed { .. }),
            "{command}"
        );
    }
    // No web views: pages are drawn by the editor, which has no blocker.
    let mut plain = example_config::editor();
    plain.set_file_system(fs.clone());
    plain.set_fetcher(net.clone());
    plain.set_blocker_lists(vec![ADS.to_owned()]).unwrap();
    plain.set_blocker_dir(Some(DIR.into()));
    assert!(!plain.blocker_status().working);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(net.fetches(), 0);
    assert!(fs.files().is_empty(), "{:?}", fs.files());
    assert!(ed.take_web_commands().is_empty());
}

// spec: web/browser#R117, web/browser#R131
#[test]
fn the_lists_are_set_by_a_command_and_reported_by_another() {
    let (fs, net) = (disk(), network());
    let (mut ed, woken) = editor(&fs, &net);
    ed.set_blocker_dir(Some(DIR.into()));
    // The default lists are not served here: each fetch fails and nothing is converted.
    settle(&mut ed, &woken);
    assert_eq!(net.fetches(), DEFAULT_BLOCKER_LISTS.len());
    assert_eq!(rule_lists(&mut ed), None);

    let outcome = ed.run_command_with_args(
        "blocker-set-lists",
        None,
        vec![Value::Str(format!("{ADS}  {PRIVACY}"))],
    );
    assert!(ran(&outcome));
    assert_eq!(ed.blocker_lists(), [ADS, PRIVACY]);
    settle(&mut ed, &woken);
    let lists = rule_lists(&mut ed).expect("rule lists");
    compile(&mut ed, &lists, false);
    assert_eq!(
        ed.message(),
        Some("Blocker: on, 2 of 2 lists, 4 rules, compiled")
    );

    // A list the host cannot compile is said to be refused, with the host's reason.
    ed.web_rule_list_event(
        &lists[1].id,
        RuleListEvent::Failed {
            message: "rule 3: bad url-filter".to_owned(),
        },
    );
    assert!(ed
        .blocker_status()
        .line()
        .ends_with("the web view refused the rules: rule 3: bad url-filter"));

    assert!(ran(&ed.run_command("blocker-status", None)));
    let report = ed.find_buffer(BLOCKER_BUFFER).expect("the report's buffer");
    let text = ed.buffer(report).unwrap().text();
    for part in [
        "Blocker: on, 2 of 2 lists, 4 rules, the web view refused",
        ADS,
        "3 filters: 2 converted (1 blocking, 1 hiding), 1 skipped",
        "1  option redirect",
        "fetched 0 days 0 hours ago",
        "refused: rule 3: bad url-filter",
        "does not count what it blocks",
    ] {
        assert!(text.contains(part), "no {part:?} in\n{text}");
    }

    // What is not a URL is refused; `default` stands for the default lists.
    assert!(matches!(
        ed.run_command_with_args(
            "blocker-set-lists",
            None,
            vec![Value::Str("nonsense".into())]
        ),
        KeyOutcome::Failed { .. }
    ));
    assert_eq!(ed.blocker_lists(), [ADS, PRIVACY]);
    assert!(ran(&ed.run_command_with_args(
        "blocker-set-lists",
        None,
        vec![Value::Str("default".into())]
    )));
    assert_eq!(ed.blocker_lists(), DEFAULT_BLOCKER_LISTS);
    // With no argument the command asks, offering the lists in use.
    assert!(ran(&ed.run_command("blocker-set-lists", None)));
    assert!(ed.minibuffer().is_some());
}

// spec: web/browser#R126
#[test]
fn the_next_run_asks_for_the_last_runs_rule_lists_before_it_converts() {
    let (fs, net) = (disk(), network());
    let (mut ed, _woken, first) = started(&fs, &net);
    compile(&mut ed, &first, false);
    wait_for_state(
        &fs,
        &format!("(rules \"{}\" \"{}\")", first[0].id, first[1].id),
    );

    // The lists' server is slow today. The host is asked for the rule lists by id alone,
    // at once: it has them compiled.
    let slow = network();
    slow.hold(ADS);
    let (mut ed, woken) = editor(&fs, &slow);
    ed.set_blocker_max_age(Duration::ZERO);
    ed.set_blocker_dir(Some(DIR.into()));
    let asked = rule_lists(&mut ed).expect("asked for at once");
    assert_eq!(
        asked
            .iter()
            .map(|l| (l.id.as_str(), l.json.as_str(), l.rules))
            .collect::<Vec<_>>(),
        [(first[0].id.as_str(), "", 1), (first[1].id.as_str(), "", 3)]
    );
    compile(&mut ed, &asked, true);
    assert!(ed.blocker_status().ready());
    assert!(ed.blocker_applies("https://news.example/"));
    slow.release(ADS);
    settle(&mut ed, &woken);
    assert_eq!(rule_lists(&mut ed), None, "the lists have not changed");

    // A host that has lost them says so, and is given the rules themselves.
    let (mut ed, woken) = editor(&fs, &net);
    ed.set_blocker_dir(Some(DIR.into()));
    let asked = rule_lists(&mut ed).expect("asked for at once");
    for list in &asked {
        ed.web_rule_list_event(
            &list.id,
            RuleListEvent::Failed {
                message: "not compiled yet".to_owned(),
            },
        );
    }
    settle(&mut ed, &woken);
    let given = rule_lists(&mut ed).expect("the rules themselves");
    assert_eq!(given, first);
    assert!(!given[0].json.is_empty());
}
