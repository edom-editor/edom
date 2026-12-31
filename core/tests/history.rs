//! Browsing history and the URL prompt (WV-0048): what is recorded and how, the file, the
//! commands, and the candidates `browse-url` offers as you type.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, KeyChord, KeyOutcome, KeySeq, MemFs, MemNet, Value, WebCommand, WebEvent,
    WebPhase,
};

const DAY: u64 = 86_400;
const START: u64 = 1_800_000_000;

thread_local! {
    /// The editor's clock in these tests: each test runs on a thread of its own.
    static NOW: Cell<u64> = const { Cell::new(START) };
}

fn clock() -> u64 {
    NOW.with(Cell::get)
}

fn advance(seconds: u64) {
    NOW.with(|now| now.set(now.get() + seconds));
}

fn keys(ed: &mut Editor, keys: &str) -> KeyOutcome {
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

fn run(ed: &mut Editor, command: &str, args: Vec<Value>) -> KeyOutcome {
    ed.menu_command(command, None, args)
}

/// An editor whose host shows web pages, over an in-memory file system, with its own clock.
fn editor() -> (Editor, Arc<MemFs>) {
    NOW.with(|now| now.set(START));
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_clock(clock);
    // An engine an init file sets (edom's default is DuckDuckGo).
    ed.set_search_engine("https://www.startpage.com/search?q=%s")
        .unwrap();
    (ed, fs)
}

/// Report that the view of `buffer` has committed to `url` and then has `title`, as a host
/// does.
fn arrive(ed: &mut Editor, buffer: BufferId, url: &str, title: &str) {
    for (phase, title, loading) in [
        (WebPhase::Started, None, true),
        (WebPhase::Committed, None, true),
        (WebPhase::Finished, Some(title), false),
    ] {
        ed.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(url.to_owned()),
                title: title.map(str::to_owned),
                loading,
                history: vec![url.to_owned()],
                index: 0,
            },
        );
    }
}

/// Open `url` in a new page buffer of `profile` and let it arrive.
fn visit_in(ed: &mut Editor, url: &str, title: &str, profile: &str) -> BufferId {
    let buffer = ed
        .browse_in_new_buffer(url, profile)
        .expect("the page opens");
    arrive(ed, buffer, url, title);
    ed.take_web_commands();
    buffer
}

fn visit(ed: &mut Editor, url: &str, title: &str) -> BufferId {
    visit_in(ed, url, title, "default")
}

fn wait_settled(ed: &mut Editor) {
    let start = Instant::now();
    loop {
        ed.poll_background();
        if ed.url_prompt_settled() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the URL prompt did not settle"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The candidates of the open prompt: text and annotation.
fn shown(ed: &Editor) -> Vec<(String, String)> {
    let minibuffer = ed.minibuffer().expect("a prompt");
    (0..minibuffer.matches().len())
        .filter_map(|i| minibuffer.matched(i))
        .map(|c| (c.text.clone(), c.annotation.clone().unwrap_or_default()))
        .collect()
}

fn texts(ed: &Editor) -> Vec<String> {
    shown(ed).into_iter().map(|(text, _)| text).collect()
}

/// Open browse-url's prompt from a buffer that is not a page, with nothing in it.
fn url_prompt(ed: &mut Editor) {
    let scratch = ed.create_buffer("*scratch-test*");
    ed.switch_to_buffer(scratch).unwrap();
    assert!(matches!(
        run(ed, "browse-url", Vec::new()),
        KeyOutcome::Ran { .. }
    ));
    wait_settled(ed);
}

// spec: web/browser#R89
#[test]
fn a_pages_prompt_starts_with_its_address_and_a_new_buffers_is_empty() {
    let (mut ed, _) = editor();
    let page = visit(&mut ed, "https://current.test/", "Current page");
    ed.switch_to_buffer(page).unwrap();
    for (command, initial) in [
        ("browse-url", "https://current.test/"),
        ("browse-url-new-buffer", ""),
    ] {
        run(&mut ed, command, Vec::new());
        wait_settled(&mut ed);
        assert_eq!(
            ed.buffer(ed.minibuffer_buffer().unwrap()).unwrap().text(),
            initial
        );
        // RET at once goes to the address shown.
        if !initial.is_empty() {
            let selected = ed.minibuffer().unwrap().selected_candidate().unwrap();
            assert_eq!(selected.text, initial);
        }
        keys(&mut ed, "s-DEL");
        type_str(&mut ed, "new query");
        assert_eq!(
            ed.buffer(ed.minibuffer_buffer().unwrap()).unwrap().text(),
            "new query"
        );
        keys(&mut ed, "C-g");
    }
}

fn opened(ed: &mut Editor) -> Vec<String> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Open { url, .. } => Some(url),
            _ => None,
        })
        .collect()
}

// ----- recording ------------------------------------------------------------------------------

// spec: web/browser#R82
#[test]
fn pages_of_the_default_profile_are_recorded_with_their_title_and_visits() {
    let (mut ed, _) = editor();
    let page = visit(
        &mut ed,
        "https://example.test/a?token=secret#part",
        "Page A",
    );
    let entry = ed
        .history_entry("https://example.test/a")
        .expect("recorded")
        .clone();
    assert_eq!(entry.title.as_deref(), Some("Page A"));
    assert_eq!(
        (entry.visits, entry.first_visit, entry.last_visit),
        (1, START, START)
    );
    assert_eq!(
        ed.history_entries().len(),
        1,
        "the query and fragment are not kept"
    );

    advance(DAY);
    arrive(
        &mut ed,
        page,
        "https://example.test/a?other=1",
        "Page A again",
    );
    let entry = ed.history_entry("https://example.test/a").unwrap();
    assert_eq!(entry.visits, 2);
    assert_eq!((entry.first_visit, entry.last_visit), (START, START + DAY));
    assert_eq!(entry.title.as_deref(), Some("Page A again"));
}

// spec: web/browser#R82
#[test]
fn private_pages_and_files_are_never_recorded() {
    let (mut ed, _) = editor();
    visit_in(&mut ed, "https://secret.test/", "Secret", "private");
    assert!(ed.history_entries().is_empty());
    assert!(ed
        .history_url(&"file:///home/me/a.html".parse().unwrap())
        .is_none());
}

// spec: web/browser#R83
#[test]
fn urls_lose_query_fragment_and_password_but_searches_keep_theirs_when_asked() {
    let (mut ed, _) = editor();
    let url = |s: &str| s.parse::<url::Url>().unwrap();
    assert_eq!(
        ed.history_url(&url("https://me:pw@bank.test/acct?id=7#top"))
            .as_deref(),
        Some("https://bank.test/acct")
    );
    let search = url("https://www.startpage.com/search?q=rust+traits");
    assert_eq!(
        ed.history_url(&search).as_deref(),
        Some("https://www.startpage.com/search")
    );
    assert!(matches!(
        run(
            &mut ed,
            "set-history-keep-searches",
            vec![Value::Str("yes".into())]
        ),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(
        ed.history_url(&search).as_deref(),
        Some("https://www.startpage.com/search?q=rust+traits")
    );
    assert_eq!(
        ed.history_url(&url("https://example.test/search?q=x"))
            .as_deref(),
        Some("https://example.test/search"),
        "only the search engine's pages"
    );
}

// spec: web/browser#R88
#[test]
fn history_off_records_nothing_and_keeps_what_there_is() {
    let (mut ed, _) = editor();
    visit(&mut ed, "https://a.test/", "A");
    assert!(matches!(
        run(&mut ed, "set-history", vec![Value::Str("no".into())]),
        KeyOutcome::Ran { .. }
    ));
    visit(&mut ed, "https://b.test/", "B");
    let urls: Vec<String> = ed.history_entries().into_iter().map(|e| e.url).collect();
    assert_eq!(urls, ["https://a.test/"]);
}

// spec: web/browser#R86
#[test]
fn past_the_most_kept_the_least_wanted_pages_go() {
    let (mut ed, _) = editor();
    ed.set_history_max(20);
    // Old pages visited once, and one old page visited often.
    for i in 0..20 {
        ed.history_record(&format!("https://old.test/{i}"), None);
    }
    for _ in 0..10 {
        ed.history_record("https://old.test/often", None);
    }
    assert_eq!(ed.history_entries().len(), 19);
    advance(200 * DAY);
    ed.history_record("https://new.test/", None);
    // The 21st page took the count past 20: a twentieth of 20, and one more, went.
    let entries = ed.history_entries();
    assert_eq!(entries.len(), 20);
    let old = entries
        .iter()
        .filter(|e| e.url != "https://old.test/often")
        .count();
    assert_eq!(old, 19, "18 old pages and the new one");
    assert!(ed.history_entry("https://new.test/").is_some());
    assert!(ed.history_entry("https://old.test/often").is_some());
}

// ----- the commands -----------------------------------------------------------------------

// spec: web/browser#R87
#[test]
fn entries_are_deleted_and_the_history_cleared_after_a_yes() {
    let (mut ed, _) = editor();
    ed.history_record("https://a.test/", None);
    advance(40 * DAY);
    ed.history_record("https://b.test/", None);
    ed.history_record("https://c.test/", None);

    run(
        &mut ed,
        "history-delete-entry",
        vec![Value::Str("https://c.test/".into())],
    );
    assert!(ed.history_entry("https://c.test/").is_none());

    run(&mut ed, "clear-history", vec![Value::Int(30)]);
    type_str(&mut ed, "no");
    keys(&mut ed, "RET");
    assert_eq!(ed.history_entries().len(), 2, "a no keeps it");
    run(&mut ed, "clear-history", vec![Value::Int(30)]);
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    let urls: Vec<String> = ed.history_entries().into_iter().map(|e| e.url).collect();
    assert_eq!(urls, ["https://b.test/"]);

    run(&mut ed, "clear-history", Vec::new());
    type_str(&mut ed, "all");
    keys(&mut ed, "RET");
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(ed.history_entries().is_empty());
}

// spec: web/browser#R91
#[test]
fn browse_history_opens_a_page_and_forgets_one_with_c_dot_d() {
    let (mut ed, _) = editor();
    ed.history_record("https://alpha.test/", Some("Alpha".into()));
    ed.history_record("https://beta.test/", Some("Beta".into()));
    let scratch = ed.create_buffer("*t*");
    ed.switch_to_buffer(scratch).unwrap();
    run(&mut ed, "browse-history", Vec::new());
    wait_settled(&mut ed);
    type_str(&mut ed, "beta");
    wait_settled(&mut ed);
    assert_eq!(texts(&ed), ["https://beta.test/"]);
    assert_eq!(
        ed.describe_key(&"C-. d".parse().unwrap()).unwrap().command,
        "history-delete-entry"
    );
    keys(&mut ed, "C-. d");
    wait_settled(&mut ed);
    assert!(ed.history_entry("https://beta.test/").is_none());
    assert!(texts(&ed).is_empty());
    keys(&mut ed, "C-g");

    run(&mut ed, "browse-history", Vec::new());
    wait_settled(&mut ed);
    type_str(&mut ed, "alp");
    wait_settled(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(opened(&mut ed), ["https://alpha.test/"]);
}

#[test]
fn the_history_file_is_private_written_atomically_and_read_back() {
    let dir = std::env::temp_dir().join(format!("edom-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("history");
    let mut ed = Editor::new();
    ed.set_clock(clock);
    ed.set_history_file(Some(file.clone())).unwrap();
    ed.history_record("https://a.test/", Some("A\ttab".into()));
    ed.history_record("https://b.test/x", None);
    ed.history_flush();
    let text = std::fs::read_to_string(&file).expect("written");
    assert!(text.starts_with("edom-history 1\n"), "{text}");
    assert!(text.contains("https://a.test/\tA tab\n"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["history"], "no temporary file is left");

    let mut back = Editor::new();
    back.set_history_file(Some(file.clone())).unwrap();
    assert_eq!(back.history_entries().len(), 2);
    assert_eq!(
        back.history_entry("https://a.test/")
            .unwrap()
            .title
            .as_deref(),
        Some("A tab")
    );
    drop(back);
    drop(ed);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_history_file_that_cannot_be_read_is_not_written_over() {
    let (mut ed, fs) = editor();
    fs.add_file("/home/me/history", "edom-history 9\nfuture\n");
    assert!(ed
        .set_history_file(Some(PathBuf::from("/home/me/history")))
        .is_err());
    ed.history_record("https://a.test/", None);
    ed.history_flush();
    assert_eq!(
        fs.file("/home/me/history").unwrap(),
        b"edom-history 9\nfuture\n"
    );
}

#[test]
fn the_writer_writes_through_the_file_system_with_mode_0600() {
    let (mut ed, fs) = editor();
    ed.set_history_file(Some(PathBuf::from("/home/me/edom/history")))
        .unwrap();
    ed.history_record("https://a.test/", None);
    ed.history_flush();
    assert_eq!(fs.mode("/home/me/edom/history"), Some(0o600));
}

// ----- the URL prompt -------------------------------------------------------------------------

// spec: web/browser#R89
#[test]
fn what_is_typed_comes_first_and_ret_does_what_it_did() {
    let (mut ed, _) = editor();
    ed.history_record("https://rust-lang.org/", Some("Rust".into()));
    url_prompt(&mut ed);
    assert_eq!(ed.minibuffer().unwrap().selected(), None, "nothing typed");
    type_str(&mut ed, "rust lang");
    // At once, before the matches arrive.
    assert_eq!(
        shown(&ed)[0],
        (
            "rust lang".to_owned(),
            "Search Startpage for rust lang".to_owned()
        )
    );
    assert_eq!(ed.minibuffer().unwrap().selected(), Some(0));
    wait_settled(&mut ed);
    assert_eq!(texts(&ed), ["rust lang", "https://rust-lang.org/"]);
    keys(&mut ed, "RET");
    assert_eq!(
        opened(&mut ed),
        ["https://www.startpage.com/search?q=rust+lang"]
    );
}

// spec: web/browser#R90
#[test]
fn words_match_in_any_order_and_as_initials() {
    let (mut ed, _) = editor();
    ed.history_record(
        "https://doc.rust-lang.org/book/",
        Some("The Rust Programming Language".into()),
    );
    ed.history_record("https://example.test/", Some("Example".into()));
    url_prompt(&mut ed);
    type_str(&mut ed, "book rust");
    wait_settled(&mut ed);
    assert_eq!(texts(&ed), ["book rust", "https://doc.rust-lang.org/book/"]);
    let annotation = &shown(&ed)[1].1;
    assert_eq!(annotation, "The Rust Programming Language  history");
    keys(&mut ed, "C-a C-k");
    type_str(&mut ed, "trpl");
    wait_settled(&mut ed);
    assert_eq!(texts(&ed), ["trpl", "https://doc.rust-lang.org/book/"]);
}

// spec: web/browser#R89, web/browser#R91
#[test]
fn an_open_page_is_switched_to() {
    let (mut ed, _) = editor();
    let page = visit(&mut ed, "https://open.test/here", "Open Here");
    url_prompt(&mut ed);
    type_str(&mut ed, "open here");
    wait_settled(&mut ed);
    assert_eq!(
        shown(&ed)[1],
        (
            "https://open.test/here".to_owned(),
            "Open Here  open".to_owned()
        )
    );
    keys(&mut ed, "<down> RET");
    assert_eq!(ed.current_buffer(), page);
    assert!(opened(&mut ed).is_empty(), "nothing is loaded");
}

// spec: web/browser#R90
#[test]
fn tab_puts_the_best_match_into_the_input() {
    let (mut ed, _) = editor();
    ed.history_record("https://github.com/rust-lang/rust", Some("rust".into()));
    url_prompt(&mut ed);
    type_str(&mut ed, "github rust");
    wait_settled(&mut ed);
    keys(&mut ed, "TAB");
    let input = ed.buffer(ed.minibuffer_buffer().unwrap()).unwrap().text();
    assert_eq!(input, "https://github.com/rust-lang/rust");
    wait_settled(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(opened(&mut ed), ["https://github.com/rust-lang/rust"]);
}

// spec: web/browser#R89
#[test]
fn a_prompt_from_a_private_page_shows_the_history_but_records_nothing() {
    let (mut ed, _) = editor();
    ed.history_record("https://known.test/", Some("Known".into()));
    let private = visit_in(&mut ed, "https://hidden.test/", "Hidden", "private");
    ed.switch_to_buffer(private).unwrap();
    run(&mut ed, "browse-url-new-buffer", Vec::new());
    wait_settled(&mut ed);
    type_str(&mut ed, "known");
    wait_settled(&mut ed);
    assert_eq!(texts(&ed), ["known", "https://known.test/"]);
    keys(&mut ed, "<down> RET");
    let new = ed.current_buffer();
    assert_eq!(
        ed.web_profile(new),
        "private",
        "it opens in the page's profile"
    );
    arrive(&mut ed, new, "https://known.test/", "Known");
    assert_eq!(ed.history_entry("https://known.test/").unwrap().visits, 1);
    assert!(ed.history_entry("https://hidden.test/").is_none());
}

/// 10,000 pages: the editor's thread does a fixed amount of work per key, and the matching
/// thread answers quickly. The numbers go to docs/design/measurements.md.
#[test]
fn ten_thousand_pages_keep_the_prompt_responsive() {
    let (mut ed, _) = editor();
    let words = [
        "rust", "lang", "docs", "github", "issues", "pull", "news", "blog", "wiki", "search",
        "maps", "mail", "video", "shop", "forum", "status",
    ];
    let started = Instant::now();
    for i in 0..10_000u32 {
        let a = words[(i as usize) % words.len()];
        let b = words[(i as usize / 16) % words.len()];
        ed.history_record(
            &format!("https://{a}{}.example.test/{b}/{i}", i % 97),
            Some(format!("{a} {b} page {i}")),
        );
        if i % 1000 == 0 {
            advance(DAY);
        }
    }
    let recording = started.elapsed();
    assert_eq!(ed.history_entries().len(), 10_000);

    let scratch = ed.create_buffer("*t*");
    ed.switch_to_buffer(scratch).unwrap();
    let open_started = Instant::now();
    run(&mut ed, "browse-url", Vec::new());
    let open = open_started.elapsed();
    wait_settled(&mut ed);

    let mut worst_key = Duration::ZERO;
    let mut worst_settle = Duration::ZERO;
    for c in "github issues".chars() {
        let key_started = Instant::now();
        ed.handle_key(KeyChord::char(c));
        worst_key = worst_key.max(key_started.elapsed());
        wait_settled(&mut ed);
        worst_settle = worst_settle.max(key_started.elapsed());
    }
    let matched = ed.minibuffer().unwrap().progress().unwrap().matched;
    eprintln!(
        "history 10k: recording {recording:?} in all; prompt open {open:?}; worst key on the \
         editor's thread {worst_key:?}; worst key to matches shown {worst_settle:?}; \
         {matched} matched"
    );
    assert!(matched > 0);
    assert!(texts(&ed).len() <= edom_core::URL_PROMPT_LIMIT + 1);
    // Bounds loose enough for a loaded machine and a debug build.
    assert!(worst_key < Duration::from_millis(50), "{worst_key:?}");
    assert!(worst_settle < Duration::from_secs(2), "{worst_settle:?}");
}

/// A page whose script moves it (`history.pushState`) without loading tells edom through
/// its script; that is a visit, with the title the page has then. A new query or fragment
/// alone is not.
// spec: web/browser#R41
#[test]
fn a_page_a_script_moves_is_a_visit() {
    let (mut ed, _) = editor();
    let page = visit(&mut ed, "https://app.test/inbox", "Inbox");
    let meta = |ed: &mut Editor, url: &str, title: &str| {
        ed.web_event(
            page,
            WebEvent::Message(format!("(meta \"1000-1\" \"{url}\" \"{title}\")")),
        );
        let start = Instant::now();
        while ed.page(page).unwrap().url() != url {
            ed.poll_background();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the meta was not applied"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    meta(&mut ed, "https://app.test/thread/42", "A thread");
    let entry = ed
        .history_entry("https://app.test/thread/42")
        .expect("recorded");
    assert_eq!(entry.title.as_deref(), Some("A thread"));
    assert_eq!(entry.visits, 1);
    // Only the fragment and query change: no new visit.
    meta(
        &mut ed,
        "https://app.test/thread/42?view=all#m3",
        "A thread",
    );
    assert_eq!(
        ed.history_entry("https://app.test/thread/42")
            .unwrap()
            .visits,
        1
    );
    assert_eq!(ed.history_entries().len(), 2);
}

/// A page that moves itself to a new path again and again records at most 20 visits in one
/// document; its URL still follows.
// spec: web/browser#R177
#[test]
fn a_page_records_at_most_twenty_script_moves_per_document() {
    let (mut ed, _) = editor();
    let page = visit(&mut ed, "https://app.test/inbox", "Inbox");
    for n in 0..30 {
        let url = format!("https://app.test/item/{n}");
        ed.web_event(
            page,
            WebEvent::Message(format!("(meta \"1000-1\" \"{url}\" \"Item\")")),
        );
        let start = Instant::now();
        while ed.page(page).unwrap().url() != url {
            ed.poll_background();
            assert!(start.elapsed() < Duration::from_secs(10), "not applied");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // The page's own visit and twenty moves.
    assert_eq!(ed.history_entries().len(), 21);
    assert!(ed.history_entry("https://app.test/item/19").is_some());
    assert!(ed.history_entry("https://app.test/item/20").is_none());
}

// ----- the history sealed with the cookie key (spec/web/browser-security.md#R48) ------------

/// A seal that "encrypts" by flipping every byte and keeps the newest generation of each
/// purpose, as the app's does with AES-GCM (shell/src/cookies.rs tests that one).
#[derive(Default)]
struct FlipSeal {
    newest: std::sync::Mutex<std::collections::HashMap<String, u64>>,
    /// Encrypting fails: the run dies before the encrypted file is written.
    broken: std::sync::atomic::AtomicBool,
}

impl FlipSeal {
    fn newest(&self, purpose: &str) -> u64 {
        *self.newest.lock().unwrap().get(purpose).unwrap_or(&0)
    }
}

impl edom_core::FileSeal for FlipSeal {
    fn seal(&self, _purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        (body.to_vec(), 1)
    }
    fn written(&self, _purpose: &str, _generation: u64) {}
    fn open(&self, _purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(bytes.to_vec())
    }
    fn open_new(&self, _purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(bytes.to_vec())
    }
    fn encrypt(&self, purpose: &str, body: &[u8]) -> Result<(Vec<u8>, u64), String> {
        if self.broken.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("the run died".to_owned());
        }
        let generation = self.newest(purpose) + 1;
        let mut out = format!("flip {purpose} {generation}\n").into_bytes();
        out.extend(body.iter().map(|b| !b));
        Ok((out, generation))
    }
    fn encrypted_written(&self, purpose: &str, generation: u64) {
        let mut newest = self.newest.lock().unwrap();
        let have = newest.entry(purpose.to_owned()).or_insert(0);
        *have = (*have).max(generation);
    }
    fn decrypt(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let at = bytes
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| "no head".to_owned())?;
        let head = std::str::from_utf8(&bytes[..at]).map_err(|_| "bad head".to_owned())?;
        let generation: u64 = head
            .strip_prefix(&format!("flip {purpose} "))
            .and_then(|g| g.parse().ok())
            .ok_or_else(|| "another purpose".to_owned())?;
        if generation < self.newest(purpose) {
            return Err("it is an older copy".to_owned());
        }
        Ok(bytes[at + 1..].iter().map(|b| !b).collect())
    }
    fn decrypt_older(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let newest = self.newest(purpose);
        self.newest.lock().unwrap().insert(purpose.to_owned(), 0);
        let opened = self.decrypt(purpose, bytes);
        self.newest
            .lock()
            .unwrap()
            .insert(purpose.to_owned(), newest);
        opened
    }
    fn encrypted_ever(&self, purpose: &str) -> bool {
        self.newest(purpose) > 0
    }
}

const HISTORY_FILE: &str = "/home/me/history";

/// A plain history of an older build: one page.
const PLAIN_HISTORY: &str = "edom-history 1\n100\t200\t4\thttps://old.example/\tOld\n";

/// An editor whose history waits for the key, over `plain` as the file if given.
fn sealed_editor(plain: Option<&str>) -> (Editor, Arc<MemFs>) {
    let (mut ed, fs) = editor();
    if let Some(text) = plain {
        fs.add_file(HISTORY_FILE, text);
    }
    ed.history_wait_for_seal();
    ed.set_history_file(Some(PathBuf::from(HISTORY_FILE)))
        .unwrap();
    (ed, fs)
}

/// The owner's run keeps the history encrypted with the cookie key: the plain file of an
/// older build is read once, when the key comes, with the visits made while it was coming,
/// and written again encrypted; what is on disk names no page; a later run opens it; a
/// plain file put in its place after is not taken.
// spec: web/browser-security#R48
#[test]
fn the_history_is_kept_encrypted_and_a_plain_one_is_taken_once() {
    let (mut ed, fs) = sealed_editor(Some(PLAIN_HISTORY));
    // Waiting for the key: nothing is read or written, visits are kept.
    assert!(ed.history_entry("https://old.example/").is_none());
    ed.history_record("https://new.example/", Some("New".into()));
    ed.history_record("https://old.example/", None);
    ed.history_flush();
    assert_eq!(fs.file(HISTORY_FILE).unwrap(), PLAIN_HISTORY.as_bytes());
    let seal = Arc::new(FlipSeal::default());
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(ed.history_encrypted());
    let old = ed
        .history_entry("https://old.example/")
        .expect("the file's page");
    assert_eq!((old.visits, old.title.as_deref()), (5, Some("Old")));
    assert_eq!(ed.history_entry("https://new.example/").unwrap().visits, 1);
    ed.history_flush();
    let bytes = fs.file(HISTORY_FILE).unwrap();
    assert!(bytes.starts_with(b"edom-history 2\n"), "{bytes:?}");
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("example"), "{text}");
    assert!(edom_core::FileSeal::encrypted_ever(&*seal, "history"));

    // The next run opens it with the key.
    let (mut next, fs) = editor();
    fs.add_file(HISTORY_FILE, &bytes);
    next.history_wait_for_seal();
    next.set_history_file(Some(PathBuf::from(HISTORY_FILE)))
        .unwrap();
    next.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert_eq!(next.history_entries().len(), 2);

    // A plain file put in its place is not taken, nor written over.
    let (mut planted, fs) = editor();
    fs.add_file(HISTORY_FILE, PLAIN_HISTORY);
    planted.history_wait_for_seal();
    planted
        .set_history_file(Some(PathBuf::from(HISTORY_FILE)))
        .unwrap();
    planted.set_web_file_seal(Ok(seal as Arc<dyn edom_core::FileSeal>));
    assert!(planted.history_entry("https://old.example/").is_none());
    assert!(
        planted
            .message()
            .is_some_and(|m| m.contains("it is not encrypted")),
        "{:?}",
        planted.message()
    );
    planted.history_record("https://other.example/", None);
    planted.history_flush();
    assert_eq!(fs.file(HISTORY_FILE).unwrap(), PLAIN_HISTORY.as_bytes());
}

/// What is forgotten while the key is coming stays forgotten once the file is read.
// spec: web/browser-security#R48, web/browser#R87
#[test]
fn a_history_cleared_while_the_key_comes_stays_cleared() {
    let (mut ed, _fs) = sealed_editor(Some(PLAIN_HISTORY));
    ed.history_record("https://new.example/", None);
    assert_eq!(ed.history_clear(None), 1);
    ed.history_record("https://after.example/", None);
    ed.set_web_file_seal(Ok(
        Arc::new(FlipSeal::default()) as Arc<dyn edom_core::FileSeal>
    ));
    let urls: Vec<String> = ed.history_entries().into_iter().map(|e| e.url).collect();
    assert_eq!(urls, ["https://after.example/"]);
}

/// Without the key (the run has none, or it was refused) an encrypted history is not read
/// and not written over; a refused key leaves a plain one as it is too.
// spec: web/browser-security#R48, web/browser#R194
#[test]
fn without_the_key_the_history_file_is_left_as_it_is() {
    let encrypted = {
        let (mut ed, fs) = sealed_editor(None);
        ed.set_web_file_seal(Ok(
            Arc::new(FlipSeal::default()) as Arc<dyn edom_core::FileSeal>
        ));
        ed.history_record("https://a.example/", None);
        ed.history_flush();
        fs.file(HISTORY_FILE).unwrap()
    };
    // A run with no key at all.
    let (mut plain, fs) = editor();
    fs.add_file(HISTORY_FILE, &encrypted);
    let error = plain
        .set_history_file(Some(PathBuf::from(HISTORY_FILE)))
        .unwrap_err();
    assert!(error.message.contains("encrypted"), "{}", error.message);
    plain.history_record("https://b.example/", None);
    plain.history_flush();
    assert_eq!(fs.file(HISTORY_FILE).unwrap(), encrypted);
    // A run whose key was refused.
    let (mut refused, fs) = sealed_editor(Some(PLAIN_HISTORY));
    refused.history_record("https://c.example/", None);
    refused.set_web_file_seal(Err("the Keychain said no".into()));
    assert!(refused.history_entry("https://c.example/").is_some());
    assert!(refused
        .message()
        .is_some_and(|m| m.contains("was not read")));
    refused.history_flush();
    assert_eq!(fs.file(HISTORY_FILE).unwrap(), PLAIN_HISTORY.as_bytes());
}

/// A run whose key never comes (no web views) reads the history plain.
// spec: web/browser-security#R48
#[test]
fn a_history_waiting_for_a_key_that_will_not_come_is_read_plain() {
    let (mut ed, _fs) = sealed_editor(Some(PLAIN_HISTORY));
    ed.history_record("https://new.example/", None);
    ed.history_seal_not_coming();
    assert!(!ed.history_encrypted());
    assert_eq!(ed.history_entries().len(), 2);
}

const BACKUP_FILE: &str = "/home/me/history.plain.bak";

fn seal_dyn(seal: &Arc<FlipSeal>) -> Arc<dyn edom_core::FileSeal> {
    seal.clone()
}

/// The migration cannot lose the plain history: it is copied to `history.plain.bak`
/// (0600) before the encrypted file is written, and the copy stays until a later run has
/// read the encrypted one back. A run killed after writing the encrypted file (before any
/// run read it back, and before the key's record of it was kept) leaves both, and the next
/// run opens the encrypted one and only then removes the copy. A run killed before writing
/// it leaves the plain file and the copy, and the next run migrates again.
// spec: web/browser-security#R48
#[test]
fn the_plain_history_is_kept_until_the_encrypted_one_is_read_back() {
    // Killed before the encrypted file is written.
    let (mut dies, fs) = sealed_editor(Some(PLAIN_HISTORY));
    let broken = Arc::new(FlipSeal::default());
    broken
        .broken
        .store(true, std::sync::atomic::Ordering::Relaxed);
    dies.set_web_file_seal(Ok(seal_dyn(&broken)));
    dies.history_flush();
    drop(dies);
    assert_eq!(fs.file(HISTORY_FILE).unwrap(), PLAIN_HISTORY.as_bytes());
    assert_eq!(fs.file(BACKUP_FILE).unwrap(), PLAIN_HISTORY.as_bytes());
    assert_eq!(fs.mode(BACKUP_FILE), Some(0o600));

    // Killed after the encrypted file is written: the copy is still there.
    let mut ed = editor_over(&fs);
    let seal = Arc::new(FlipSeal::default());
    ed.set_web_file_seal(Ok(seal_dyn(&seal)));
    ed.history_flush();
    drop(ed);
    assert!(fs
        .file(HISTORY_FILE)
        .unwrap()
        .starts_with(b"edom-history 2\n"));
    assert_eq!(fs.file(BACKUP_FILE).unwrap(), PLAIN_HISTORY.as_bytes());

    // The next run, whose key kept no record of the write (the kill came first), reads it
    // back, and only then is the copy removed.
    let mut next = editor_over(&fs);
    next.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    assert!(next.history_entry("https://old.example/").is_some());
    assert!(fs.file(BACKUP_FILE).is_none());
}

/// An encrypted history that does not open is moved aside, never written over; a new one
/// is begun, and the plain copy is offered and taken back by `history-restore-backup`.
// spec: web/browser-security#R48
#[test]
fn an_encrypted_history_that_does_not_open_is_moved_aside_and_the_copy_offered() {
    let (mut ed, fs) = sealed_editor(Some(PLAIN_HISTORY));
    ed.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    ed.history_flush();
    drop(ed);
    // Garbled where it is stored.
    let garbled = b"edom-history 2\nflip history 1\n\x01\x02".to_vec();
    fs.add_file(HISTORY_FILE, &garbled);
    let mut next = editor_over(&fs);
    next.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    let said = next.message().unwrap_or_default().to_owned();
    assert!(said.contains("did not open"), "{said}");
    assert!(said.contains("history.plain.bak"), "{said}");
    assert!(said.contains("history-restore-backup"), "{said}");
    assert_eq!(fs.file("/home/me/history.unopened").unwrap(), garbled);
    assert!(next.history_entry("https://old.example/").is_none());
    run(&mut next, "history-restore-backup", Vec::new());
    assert!(next.history_entry("https://old.example/").is_some());
    next.history_flush();
    assert!(fs
        .file(HISTORY_FILE)
        .unwrap()
        .starts_with(b"edom-history 2\n"));
    // A second one that does not open does not replace the first set aside.
    fs.add_file(HISTORY_FILE, &garbled);
    let mut third = editor_over(&fs);
    third.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    assert!(fs.file("/home/me/history.unopened.1").is_some());
    assert_eq!(fs.file("/home/me/history.unopened").unwrap(), garbled);
}

/// An editor whose history waits for the key, over the files of `fs`.
fn editor_over(fs: &Arc<MemFs>) -> Editor {
    let (mut ed, _) = editor();
    ed.set_file_system(fs.clone());
    ed.history_wait_for_seal();
    ed.set_history_file(Some(PathBuf::from(HISTORY_FILE)))
        .unwrap();
    ed
}

/// A plain history of an older build: two pages, one visited long ago.
const PLAIN_TWO: &str =
    "edom-history 1\n100\t200\t4\thttps://old.example/\tOld\n100\t9000000000\t1\thttps://recent.example/\tRecent\n";

/// Clearing the history clears its plain copy: all of it with it, the pages older than the
/// days asked with those; a page deleted after the copy was made is not taken back from it
/// (spec/web/browser-security.md D38).
// spec: web/browser-security#R50
#[test]
fn clearing_or_deleting_reaches_the_plain_copy() {
    let backup_text = |fs: &Arc<MemFs>| fs.file(BACKUP_FILE).map(|b| String::from_utf8(b).unwrap());
    // A page deleted is not taken back.
    let (mut ed, fs) = sealed_editor(Some(PLAIN_TWO));
    ed.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    assert!(backup_text(&fs).unwrap().contains("old.example"));
    assert!(ed.history_delete("https://old.example/"));
    let kept = backup_text(&fs).expect("the copy stays for the other pages");
    assert!(!kept.contains("old.example"), "{kept}");
    assert!(kept.contains("recent.example"), "{kept}");
    run(&mut ed, "history-restore-backup", Vec::new());
    assert!(ed.history_entry("https://old.example/").is_none());
    assert!(ed.history_entry("https://recent.example/").is_some());

    // A number of days drops the older pages from the copy.
    let (mut ed, fs) = sealed_editor(Some(PLAIN_TWO));
    ed.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    advance(0);
    let cut_days = (clock() - 300) / 86_400;
    ed.history_clear(Some(cut_days));
    let kept = backup_text(&fs).unwrap_or_default();
    assert!(!kept.contains("old.example"), "{kept}");

    // All of it removes the copy.
    let (mut ed, fs) = sealed_editor(Some(PLAIN_TWO));
    ed.set_web_file_seal(Ok(seal_dyn(&Arc::new(FlipSeal::default()))));
    assert!(fs.file(BACKUP_FILE).is_some());
    ed.history_clear(None);
    assert!(fs.file(BACKUP_FILE).is_none());
    let error = ed.history_restore_backup().unwrap_err();
    assert!(error.message.contains("history.plain.bak"), "{error}");
    assert!(ed.history_entries().is_empty());
}

/// An older encrypted history moved aside (a backup of the edom directory put back, or a
/// power loss after the key's record was kept) is offered, and `history-restore-backup`
/// takes its pages back though it is older than the last written; one that does not open
/// with the key is left as it is (spec/web/browser-security.md D39).
// spec: web/browser-security#R51
#[test]
fn an_older_history_moved_aside_is_taken_back_on_request() {
    let seal = Arc::new(FlipSeal::default());
    let (mut ed, fs) = sealed_editor(None);
    ed.set_web_file_seal(Ok(seal_dyn(&seal)));
    ed.history_record("https://kept.example/", Some("Kept".into()));
    ed.history_flush();
    let older = fs.file(HISTORY_FILE).unwrap();
    ed.history_record("https://later.example/", None);
    ed.history_flush();
    drop(ed);
    // The older copy put back where the history is.
    fs.add_file(HISTORY_FILE, &older);
    let mut next = editor_over(&fs);
    next.set_web_file_seal(Ok(seal_dyn(&seal)));
    let said = next.message().unwrap_or_default().to_owned();
    assert!(said.contains("history.unopened"), "{said}");
    assert!(said.contains("history-restore-backup"), "{said}");
    assert!(next.history_entry("https://kept.example/").is_none());
    run(&mut next, "history-restore-backup", Vec::new());
    assert!(next.history_entry("https://kept.example/").is_some());
    let said = next.message().unwrap_or_default().to_owned();
    assert!(said.contains("history.unopened"), "{said}");
    // The file is kept: taken back, not moved or removed.
    assert_eq!(fs.file("/home/me/history.unopened").unwrap(), older);
    // Clearing every page forgets what was set aside too.
    next.history_clear(None);
    assert!(fs.file("/home/me/history.unopened").is_none());
    // A garbled one (not this key's) is said and left.
    fs.add_file(
        "/home/me/history.unopened",
        b"edom-history 2\nflip history 1\n\x01",
    );
    let error = next.history_restore_backup().unwrap_err();
    assert!(error.message.contains("history.unopened"), "{error}");
    assert!(fs.file("/home/me/history.unopened").is_some());
}

/// A page deleted after its history was set aside does not come back with
/// `history-restore-backup`; a set-aside history this run cannot open is marked, and the
/// restore says that what was deleted may come back (spec/web/browser-security.md D43).
// spec: web/browser-security#R53
#[test]
fn a_page_deleted_after_its_history_was_set_aside_stays_deleted() {
    let seal = Arc::new(FlipSeal::default());
    let (mut ed, fs) = sealed_editor(None);
    ed.set_web_file_seal(Ok(seal_dyn(&seal)));
    ed.history_record("https://secret.example/", Some("Secret".into()));
    ed.history_record("https://kept.example/", Some("Kept".into()));
    ed.history_record("https://other.example/", Some("Other".into()));
    ed.history_flush();
    let older = fs.file(HISTORY_FILE).unwrap();
    ed.history_record("https://later.example/", None);
    ed.history_flush();
    drop(ed);
    fs.add_file(HISTORY_FILE, &older);
    let mut next = editor_over(&fs);
    next.set_web_file_seal(Ok(seal_dyn(&seal)));
    assert!(fs.file("/home/me/history.unopened").is_some());
    next.history_delete("https://secret.example/");
    run(&mut next, "history-restore-backup", Vec::new());
    assert!(next.history_entry("https://kept.example/").is_some());
    assert!(
        next.history_entry("https://secret.example/").is_none(),
        "the deleted page came back"
    );
    // One that does not open this run is marked, and the restore says so.
    fs.add_file(
        "/home/me/history.unopened.1",
        b"edom-history 2\nflip history 1\n\x01",
    );
    next.history_delete("https://kept.example/");
    assert!(fs.file("/home/me/history.forgotten").is_some());
    let _ = next.run_command("history-restore-backup", None);
    let said = next.message().unwrap_or_default().to_owned();
    assert!(said.contains("may have come back"), "{said}");
}

/// A set-aside history whose rewrite fails (a full disk) is kept, with every other page in
/// it; it is marked, where the disk takes the mark, so that a restore says what was deleted
/// may come back (browser R205, D53).
// spec: web/browser#R205
#[test]
fn a_failed_rewrite_never_removes_a_set_aside_history() {
    let seal = Arc::new(FlipSeal::default());
    let (mut ed, fs) = sealed_editor(None);
    ed.set_web_file_seal(Ok(seal_dyn(&seal)));
    ed.history_record("https://secret.example/", Some("Secret".into()));
    ed.history_record("https://kept.example/", Some("Kept".into()));
    ed.history_flush();
    let older = fs.file(HISTORY_FILE).unwrap();
    ed.history_record("https://later.example/", None);
    ed.history_flush();
    drop(ed);
    fs.add_file(HISTORY_FILE, &older);
    let mut next = editor_over(&fs);
    next.set_web_file_seal(Ok(seal_dyn(&seal)));
    assert!(fs.file("/home/me/history.unopened").is_some());
    fs.fail(
        edom_core::fs::MemOp::CreateNew,
        edom_core::FsErrorKind::Other,
    );
    fs.fail(edom_core::fs::MemOp::Rename, edom_core::FsErrorKind::Other);
    next.history_delete("https://secret.example/");
    fs.clear_failures();
    assert!(
        fs.file("/home/me/history.unopened").is_some(),
        "the set-aside history was removed with every page in it"
    );
    // The pages beside the deleted one come back with a restore.
    let _ = next.run_command("history-restore-backup", None);
    assert!(next.history_entry("https://kept.example/").is_some());
}

/// A password pasted by mistake (a marked pasteboard item) into the URL prompt opens the
/// page but is not kept in the browsing history (spec/input/minibuffer.md#R99).
// spec: input/minibuffer#R99
#[test]
fn a_url_with_a_pasted_password_is_not_kept_in_the_history() {
    let (mut ed, _fs) = editor();
    keys(&mut ed, "C-x g");
    keys(&mut ed, "C-a C-k");
    ed.clipboard_arrived_marked("https://me:hunter2@pw.example/".to_owned(), true);
    keys(&mut ed, "C-y RET");
    let buffer = ed.current_buffer();
    arrive(&mut ed, buffer, "https://pw.example/", "PW");
    assert!(ed.history_entry("https://pw.example/").is_none());
    // A page it goes on to is recorded as ever.
    arrive(&mut ed, buffer, "https://next.example/", "Next");
    assert!(ed.history_entry("https://next.example/").is_some());
}
