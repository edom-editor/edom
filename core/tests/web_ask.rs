//! What pages ask of the owner (P-01) and windows they open (P-04), without a host: the test
//! plays the host, asks as WebKit's UI delegate would and reads the answers the editor
//! sends back.

use std::path::PathBuf;
use std::sync::Arc;

use edom_core::{
    BufferId, Editor, KeyChord, KeyOutcome, KeySeq, MemFs, MemNet, Value, WebAnswer, WebCommand,
    WebEvent, WebQuestion,
};

const URL: &str = "https://bank.example/start";
const ORIGIN: &str = "https://bank.example";
const PERMISSIONS: &str = "/home/me/web/permissions";

fn key(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let keys: KeySeq = keys.parse().expect("key syntax");
    let mut outcome = KeyOutcome::Pending;
    for chord in keys.chords() {
        outcome = ed.handle_key(*chord);
    }
    outcome
}

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/web");
    fs.add_file("/home/me/statement.pdf", "%PDF");
    fs
}

fn editor(fs: &Arc<MemFs>) -> Editor {
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_web_permissions_file(Some(PathBuf::from(PERMISSIONS)));
    ed
}

fn open(ed: &mut Editor, url: &str) -> BufferId {
    let buffer = ed.browse(url).expect("the page opens");
    ed.take_web_commands();
    buffer
}

/// The answers sent to the host since the last call.
fn answers(ed: &mut Editor) -> Vec<(u64, Option<WebAnswer>)> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Answer { request, answer } => Some((request, answer)),
            _ => None,
        })
        .collect()
}

fn camera() -> WebQuestion {
    WebQuestion::Media {
        camera: true,
        microphone: false,
    }
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|active| active.prompt().to_owned())
        .unwrap_or_default()
}

/// What a private page asks, and what the owner answers, is said in the echo area but kept
/// out of `*Messages*`; so is a link it opens in a new buffer.
// spec: web/browser#R186
#[test]
fn a_private_pages_questions_and_links_stay_out_of_messages() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = ed
        .browse_in_profile(URL, "private")
        .expect("the page opens");
    ed.take_web_commands();
    ed.web_question(page, 7, ORIGIN, true, camera());
    ed.handle_key(KeyChord::char('n'));
    key(&mut ed, "RET");
    assert!(ed.message().unwrap().contains("Refused bank.example"));
    ed.web_link_in_new_buffer(page, "https://bank.example/secret-statement", false);
    assert!(ed.message().unwrap().contains("secret-statement"));
    let log = ed.message_log();
    assert!(!log.contains("bank.example"), "{log}");
}

// spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109, web/browser#R110
#[test]
fn the_camera_is_refused_unless_the_owner_says_yes() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.web_question(page, 7, ORIGIN, true, camera());
    assert_eq!(
        prompt(&ed),
        "bank.example wants the camera: y / n / always for this site "
    );
    // Nothing is answered while the question is open.
    assert!(answers(&mut ed).is_empty());
    for c in "n".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(7, Some(WebAnswer::Yes(false)))]);
    assert!(ed
        .message()
        .unwrap()
        .contains("Refused bank.example the camera"));

    // Leaving the prompt refuses too.
    ed.web_question(page, 8, ORIGIN, true, camera());
    key(&mut ed, "C-g");
    assert_eq!(answers(&mut ed), [(8, None)]);
    assert!(ed.minibuffer().is_none());

    // `y` grants this once and remembers nothing.
    ed.web_question(page, 9, ORIGIN, true, camera());
    ed.handle_key(KeyChord::char('y'));
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(9, Some(WebAnswer::Yes(true)))]);
    assert!(ed.web_permissions().is_empty());
    assert!(fs.file(PERMISSIONS).is_none());
}

// spec: web/browser#R152
#[test]
fn only_the_owners_typed_keys_answer_a_permission_or_upload_question() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    for (request, question, typed) in [
        (1, camera(), "always"),
        (
            2,
            WebQuestion::Files {
                multiple: false,
                directories: false,
            },
            "/home/me/statement.pdf",
        ),
    ] {
        ed.web_question(page, request, ORIGIN, true, question);
        let asked = ed.minibuffer().expect("asked");
        assert!(asked.owner_only(), "{}", asked.prompt());
        let minibuffer = asked.buffer();
        // Lisp (a command run without a key) cannot accept it.
        let input_len = ed.buffer(minibuffer).unwrap().len_chars();
        ed.apply_batch(
            minibuffer,
            &[edom_core::Op::Insert {
                pos: input_len as u64,
                text: typed.to_owned(),
            }],
            edom_core::TxnSource::Lisp,
            None,
            None,
        )
        .unwrap_err();
        let outcome = ed.run_command("exit-minibuffer", None);
        assert!(
            matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("typed by the owner")),
            "{outcome:?}"
        );
        assert!(answers(&mut ed).is_empty());
        key(&mut ed, "C-g");
        answers(&mut ed);
    }
    assert!(ed.web_permissions().is_empty());
}

// spec: web/browser#R111, web/browser#R178
#[test]
fn always_is_kept_per_profile_and_origin_in_a_private_file_and_can_be_taken_back() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.web_question(
        page,
        1,
        ORIGIN,
        true,
        WebQuestion::Media {
            camera: true,
            microphone: true,
        },
    );
    assert!(prompt(&ed).contains("wants the camera and the microphone"));
    for c in "always".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(1, Some(WebAnswer::Yes(true)))]);
    let saved = String::from_utf8(fs.file(PERMISSIONS).expect("saved")).unwrap();
    assert!(saved.starts_with("edom-permissions 1\n"), "{saved}");
    assert!(
        saved.contains("allow\tdefault\thttps://bank.example\tcamera\n"),
        "{saved}"
    );
    assert!(
        saved.contains("allow\tdefault\thttps://bank.example\tmicrophone\n"),
        "{saved}"
    );
    assert_eq!(fs.mode(PERMISSIONS), Some(0o600));

    // Asked again, it is answered at once, without a prompt.
    ed.web_question(page, 2, ORIGIN, true, camera());
    assert!(ed.minibuffer().is_none());
    assert_eq!(answers(&mut ed), [(2, Some(WebAnswer::Yes(true)))]);
    // But not while no window shows the page (R178): out of sight, it gets no camera.
    ed.create_buffer("notes");
    ed.run_command_with_args("switch-to-buffer", None, vec![Value::Str("notes".into())]);
    ed.web_question(page, 20, ORIGIN, true, camera());
    assert_eq!(answers(&mut ed), [(20, None)]);
    ed.run_command_with_args(
        "switch-to-buffer",
        None,
        vec![Value::Str(ed.buffer_name(page).unwrap().to_owned())],
    );
    // Another origin, or another profile, is asked.
    ed.web_question(page, 3, "https://evil.example", false, camera());
    assert!(
        prompt(&ed).starts_with("evil.example (a frame in bank.example) wants the camera"),
        "{}",
        prompt(&ed)
    );
    key(&mut ed, "C-g");
    assert_eq!(answers(&mut ed), [(3, None)]);

    // A new run reads the grants back.
    let mut again = editor(&fs);
    assert_eq!(again.web_permissions().len(), 2);
    let page = open(&mut again, URL);
    again.web_question(page, 4, ORIGIN, true, camera());
    assert_eq!(answers(&mut again), [(4, Some(WebAnswer::Yes(true)))]);

    // Listing and taking back.
    again.run_command("web-permissions", None);
    assert!(again
        .message()
        .unwrap()
        .contains("default https://bank.example camera"));
    again.run_command_with_args(
        "web-revoke-permission",
        None,
        vec![Value::Str("default https://bank.example camera".to_owned())],
    );
    assert_eq!(again.web_permissions().len(), 1);
    let saved = String::from_utf8(fs.file(PERMISSIONS).unwrap()).unwrap();
    assert!(!saved.contains("\tcamera\n"), "{saved}");
    again.web_question(page, 5, ORIGIN, true, camera());
    assert!(again.minibuffer().is_some());
    key(&mut again, "C-g");
    again.run_command_with_args(
        "web-revoke-permission",
        None,
        vec![Value::Str("all".to_owned())],
    );
    assert!(again.web_permissions().is_empty());
}

// spec: web/browser#R111
#[test]
fn a_private_page_s_grant_lasts_for_the_run() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = ed.browse_in_profile(URL, "private").unwrap();
    ed.take_web_commands();
    ed.web_question(page, 1, ORIGIN, true, WebQuestion::Motion);
    assert!(prompt(&ed).contains("wants the device's motion"));
    for c in "always".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(1, Some(WebAnswer::Yes(true)))]);
    assert_eq!(ed.web_permissions().len(), 1);
    let saved = String::from_utf8(fs.file(PERMISSIONS).unwrap_or_default()).unwrap();
    assert!(!saved.contains("private"), "{saved}");
}

// spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109, web/browser#R110
#[test]
fn questions_wait_their_turn_and_dialogs_show_the_origin() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.web_question(
        page,
        1,
        ORIGIN,
        true,
        WebQuestion::Alert("Your session\nends soon".into()),
    );
    ed.web_question(
        page,
        2,
        ORIGIN,
        true,
        WebQuestion::Confirm("Transfer €100?".into()),
    );
    ed.web_question(
        page,
        3,
        "http://bank.example:8080",
        true,
        WebQuestion::Prompt {
            text: "Your name?".into(),
            default: "Ann".into(),
        },
    );
    assert_eq!(ed.web_questions(), 3);
    assert_eq!(
        prompt(&ed),
        "bank.example says: Your session ends soon (RET) "
    );
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(1, Some(WebAnswer::Done))]);
    // The next one is asked at once.
    assert_eq!(prompt(&ed), "bank.example asks: Transfer €100? (y or n) ");
    ed.handle_key(KeyChord::char('y'));
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(2, Some(WebAnswer::Yes(true)))]);
    // An origin over http says so, with its port.
    assert_eq!(prompt(&ed), "http://bank.example:8080 asks: Your name? ");
    key(&mut ed, "RET");
    assert_eq!(
        answers(&mut ed),
        [(3, Some(WebAnswer::Text(Some("Ann".to_owned()))))]
    );
    assert_eq!(ed.web_questions(), 0);

    // Left: an alert counts as seen, a confirm as Cancel, a prompt as no text.
    ed.web_question(page, 4, ORIGIN, true, WebQuestion::Alert("x".into()));
    key(&mut ed, "C-g");
    assert_eq!(answers(&mut ed), [(4, Some(WebAnswer::Done))]);
    ed.web_question(page, 5, ORIGIN, true, WebQuestion::Confirm("x".into()));
    key(&mut ed, "C-g");
    assert_eq!(answers(&mut ed), [(5, None)]);
}

// spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109, web/browser#R110
// spec: web/browser#R153
#[test]
fn a_question_waits_for_another_prompt_and_a_closed_page_s_are_refused() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    // The owner is typing in another prompt: the page's question waits.
    key(&mut ed, "M-x");
    assert!(ed.minibuffer().is_some());
    ed.web_question(page, 1, ORIGIN, true, camera());
    assert!(!prompt(&ed).contains("camera"));
    key(&mut ed, "C-g");
    assert!(prompt(&ed).contains("wants the camera"));
    key(&mut ed, "C-g");
    assert_eq!(answers(&mut ed), [(1, None)]);

    // A question from a buffer that is not a page is refused at once.
    ed.web_question(9999, 2, ORIGIN, true, camera());
    assert_eq!(answers(&mut ed), [(2, None)]);
    // So are those of a page closed while they waited.
    key(&mut ed, "M-x");
    ed.web_question(page, 3, ORIGIN, true, camera());
    ed.remove_buffer(page).unwrap();
    key(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert!(answers(&mut ed).contains(&(3, None)));
}

// spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109, web/browser#R110
#[test]
fn an_upload_is_one_file_the_owner_names() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.web_question(
        page,
        1,
        ORIGIN,
        true,
        WebQuestion::Files {
            multiple: true,
            directories: false,
        },
    );
    assert!(prompt(&ed).starts_with("bank.example wants a file to upload: "));
    for c in "statement.pdf".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "RET");
    assert_eq!(
        answers(&mut ed),
        [(
            1,
            Some(WebAnswer::Files(vec![PathBuf::from(
                "/home/me/statement.pdf"
            )]))
        )]
    );
    // A name that is no file uploads nothing.
    ed.web_question(
        page,
        2,
        ORIGIN,
        true,
        WebQuestion::Files {
            multiple: false,
            directories: false,
        },
    );
    for c in "nothing-here".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(2, None)]);
    assert!(ed.message().unwrap().contains("Nothing uploaded"));
}

/// The upload prompt is a file prompt as find-file's: its category is `file` (so the
/// marginalia package annotates it), paths complete, the files the owner opened in the
/// directory come first, and none of it reaches the page: with nothing typed `RET` still
/// sends nothing, whatever is listed first (spec/input/minibuffer.md#R105).
// spec: web/browser#R110, input/minibuffer#R105, input/minibuffer#R106
#[test]
fn an_upload_prompt_completes_files_as_find_file_does() {
    let fs = files();
    fs.add_file("/home/me/notes.txt", "n");
    fs.add_dir("/home/me/Downloads");
    let mut ed = editor(&fs);
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    ed.open_local_file("/home/me/notes.txt").unwrap();
    let page = open(&mut ed, URL);
    for (request, directories) in [(1, false), (2, true)] {
        ed.web_question(
            page,
            request,
            ORIGIN,
            true,
            WebQuestion::Files {
                multiple: false,
                directories,
            },
        );
        let asked = ed.minibuffer().expect("asked");
        assert!(
            matches!(asked.category(), Some(edom_core::Category::Files { .. })),
            "{:?}",
            asked.category()
        );
        assert_eq!(asked.category().unwrap().name(), "file");
        key(&mut ed, "C-g");
        assert_eq!(answers(&mut ed), [(request, None)]);
    }
    ed.web_question(
        page,
        3,
        ORIGIN,
        true,
        WebQuestion::Files {
            multiple: false,
            directories: false,
        },
    );
    let shown = |ed: &Editor| -> Vec<String> {
        let mini = ed.minibuffer().unwrap();
        (0..mini.matches().len())
            .map(|i| mini.matched(i).unwrap().text.clone())
            .collect()
    };
    // The file opened last comes first, then the directory's order.
    assert_eq!(
        shown(&ed),
        ["notes.txt", "Downloads/", "statement.pdf", "web/"]
    );
    // Nothing typed: the input is selected, and RET sends nothing.
    assert_eq!(ed.minibuffer().unwrap().selected(), None);
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(3, None)]);
    // TAB completes a path.
    ed.web_question(
        page,
        4,
        ORIGIN,
        true,
        WebQuestion::Files {
            multiple: false,
            directories: false,
        },
    );
    for c in "stat".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "TAB");
    let input = ed.minibuffer().map(|m| m.buffer()).unwrap();
    assert_eq!(ed.buffer(input).unwrap().text(), "~/statement.pdf");
    key(&mut ed, "RET");
    assert_eq!(
        answers(&mut ed),
        [(
            4,
            Some(WebAnswer::Files(vec![PathBuf::from(
                "/home/me/statement.pdf"
            )]))
        )]
    );
}

// spec: web/browser#R17, web/browser#R18
#[test]
fn a_window_a_page_opens_is_a_page_of_its_own_next_to_its_opener() {
    let fs = files();
    let mut ed = editor(&fs);
    let opener = ed.browse_in_profile(URL, "private").unwrap();
    ed.take_web_commands();
    let popup = ed
        .web_popup(opener, "https://pay.example/3ds")
        .expect("a page for the window");
    assert_ne!(popup, opener);
    assert!(ed.is_web_page(popup));
    assert!(ed.is_web_page(opener));
    assert_eq!(ed.web_profile(popup), "private");
    assert_eq!(ed.web_opener(popup), Some(opener));
    assert_eq!(ed.main_buffer(), popup);
    // No address of its own until its view commits a document (browser-security R96).
    assert_eq!(ed.page(popup).unwrap().url(), "about:blank");
    assert_eq!(
        ed.page(popup).unwrap().loading(),
        Some("https://pay.example/3ds")
    );
    // The host made the view: nothing is opened or loaded by the editor.
    assert!(ed.take_web_commands().is_empty());
    // The window closes itself: its page goes, and the opener is shown again.
    ed.web_event(popup, WebEvent::Closed);
    assert!(!ed.is_web_page(popup));
    assert_eq!(ed.main_buffer(), opener);
    assert_eq!(ed.page(opener).unwrap().url(), URL);
    // A buffer that is no page opens no window.
    assert_eq!(ed.web_popup(9999, "https://x.example/"), None);
}

// spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109, web/browser#R110
#[test]
fn a_page_cannot_flood_the_minibuffer_nor_ask_out_of_sight() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    for request in 1..=5 {
        ed.web_question(
            page,
            request,
            ORIGIN,
            true,
            WebQuestion::Confirm("Again?".into()),
        );
    }
    // One is asked and three wait: the fifth is refused at once (SEC-0100).
    assert_eq!(answers(&mut ed), [(5, None)]);
    assert_eq!(ed.web_questions(), 4);
    // A page no window shows asks nothing.
    let fs = files();
    let mut ed = editor(&fs);
    let hidden = open(&mut ed, URL);
    ed.create_buffer("notes");
    ed.run_command_with_args("switch-to-buffer", None, vec![Value::Str("notes".into())]);
    assert_ne!(ed.current_buffer(), hidden);
    ed.web_question(hidden, 9, ORIGIN, true, camera());
    assert_eq!(answers(&mut ed), [(9, None)]);
    assert!(ed.minibuffer().is_none());
}

// spec: web/browser#R151
#[test]
fn of_a_pages_questions_refused_at_once_only_the_first_says_so() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    for request in 1..=4 {
        ed.web_question(page, request, ORIGIN, true, WebQuestion::Alert("x".into()));
    }
    answers(&mut ed);
    let before = ed.message_log().lines().count();
    for request in 10..60 {
        ed.web_question(page, request, ORIGIN, true, WebQuestion::Alert("x".into()));
    }
    let refused = answers(&mut ed);
    assert_eq!(refused.len(), 50, "every one is answered");
    let said = ed.message_log().lines().count() - before;
    assert!(said <= 1, "{said} messages for 50 refusals");
}

// spec: web/browser#R153
#[test]
fn a_pages_questions_are_forgotten_and_refused_when_it_goes() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    key(&mut ed, "M-x");
    ed.web_question(page, 1, ORIGIN, true, WebQuestion::Alert("one".into()));
    ed.web_question(page, 2, ORIGIN, true, WebQuestion::Alert("two".into()));
    answers(&mut ed);
    ed.remove_buffer(page).unwrap();
    // Refused when the buffer goes, not when the prompt is free again.
    let refused = answers(&mut ed);
    assert!(
        refused.contains(&(1, None)) && refused.contains(&(2, None)),
        "{refused:?}"
    );
    assert_eq!(ed.web_questions(), 0);
}

/// A question asked because its page's window was just selected ignores the keys typed on
/// after the window switch, whatever its kind (spec/web/browser-security.md#R42).
// spec: web/browser-security#R42
#[test]
fn keys_typed_on_after_selecting_a_pages_window_do_not_answer_its_question() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.run_command("split-window-below", None);
    // The page in one window, notes selected in the other.
    if ed.window_buffer(ed.selected_window()) == Some(page) {
        ed.run_command("other-window", None);
    }
    ed.create_buffer("notes");
    ed.run_command_with_args("switch-to-buffer", None, vec![Value::Str("notes".into())]);
    assert_ne!(ed.current_buffer(), page);
    assert!(ed
        .windows()
        .iter()
        .any(|w| ed.window_buffer(*w) == Some(page)));
    ed.web_question(
        page,
        1,
        ORIGIN,
        true,
        WebQuestion::Confirm("Transfer?".into()),
    );
    assert!(ed.minibuffer().is_none(), "asked out of its window");
    // The owner goes to the page's window and types on.
    ed.set_question_delay(std::time::Duration::from_secs(30));
    key(&mut ed, "C-x o");
    assert!(prompt(&ed).contains("Transfer?"), "{}", prompt(&ed));
    assert!(ed.minibuffer().unwrap().guards_typed_ahead());
    ed.handle_key(KeyChord::char('y'));
    key(&mut ed, "RET");
    assert!(answers(&mut ed).is_empty(), "typed-ahead keys answered it");
    assert!(ed.minibuffer().is_some());
}

/// A question that waits is its document's: when the page has gone to another document
/// before it is asked, it is refused, never asked over the new page
/// (spec/web/browser-security.md#R41).
// spec: web/browser-security#R41
#[test]
fn a_waiting_question_of_a_page_that_has_gone_is_refused() {
    use edom_core::WebPhase;
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.run_command("split-window-below", None);
    if ed.window_buffer(ed.selected_window()) == Some(page) {
        ed.run_command("other-window", None);
    }
    ed.create_buffer("notes");
    ed.run_command_with_args("switch-to-buffer", None, vec![Value::Str("notes".into())]);
    ed.web_question(page, 1, ORIGIN, true, camera());
    assert!(ed.minibuffer().is_none());
    // The page goes elsewhere while the question waits.
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        ed.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some("https://other.example/".to_owned()),
                title: None,
                loading: phase != WebPhase::Finished,
                history: vec!["https://other.example/".to_owned()],
                index: 0,
            },
        );
    }
    answers(&mut ed);
    key(&mut ed, "C-x o");
    assert!(
        ed.minibuffer().is_none(),
        "asked over another document: {}",
        prompt(&ed)
    );
    assert_eq!(answers(&mut ed), [(1, None)]);
    assert!(ed
        .message_log()
        .contains("asked from a page that has gone: refused"));
}

/// A folder upload (`webkitdirectory`) says it is one, starts at the downloads directory,
/// sends nothing for an input left as it started or for the home directory, and says how
/// many files go and to which origin (spec/web/browser-security.md#R84).
// spec: web/browser-security#R84
#[test]
fn a_folder_upload_says_it_is_one_and_never_sends_the_home_directory() {
    let fs = files();
    fs.add_dir("/home/me/Downloads");
    fs.add_file("/home/me/Downloads/photos/a.jpg", "a");
    fs.add_file("/home/me/Downloads/photos/trip/b.jpg", "b");
    let mut ed = editor(&fs);
    ed.set_downloads_dir(Some(PathBuf::from("/home/me/Downloads")));
    let page = open(&mut ed, URL);
    let folder = WebQuestion::Files {
        multiple: true,
        directories: true,
    };
    let type_in = |ed: &mut Editor, text: &str| {
        for c in text.chars() {
            ed.handle_key(KeyChord::char(c));
        }
    };
    ed.web_question(page, 1, ORIGIN, true, folder.clone());
    assert_eq!(
        prompt(&ed),
        "bank.example wants a folder, every file in it: ",
        "a folder upload did not say it is one"
    );
    let shown = ed.minibuffer().map(|m| m.buffer()).expect("a prompt");
    let input = ed.buffer(shown).map(|b| b.text()).unwrap_or_default();
    assert_eq!(input, "~/Downloads/");
    // Left as it started: nothing.
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(1, None)]);
    // The home directory: nothing.
    ed.web_question(page, 2, ORIGIN, true, folder.clone());
    type_in(&mut ed, "..");
    key(&mut ed, "RET");
    assert_eq!(answers(&mut ed), [(2, None)], "the home directory was sent");
    // A folder the owner typed: sent, and said with its count.
    ed.web_question(page, 3, ORIGIN, true, folder);
    type_in(&mut ed, "photos");
    // RET on a directory goes into it; the second sends it.
    key(&mut ed, "RET");
    key(&mut ed, "RET");
    assert_eq!(
        answers(&mut ed),
        [(
            3,
            Some(WebAnswer::Files(vec![PathBuf::from(
                "/home/me/Downloads/photos"
            )]))
        )]
    );
    assert_eq!(
        ed.message(),
        Some("Uploading the folder ~/Downloads/photos and everything in it (2 files) to bank.example")
    );
}

/// A question open in the minibuffer goes with its document: when the page's main frame
/// commits another, the prompt closes and the question is refused, so that the owner never
/// answers `y` or `always` with another site on screen (spec/web/browser-security.md#R98).
// spec: web/browser-security#R98
#[test]
fn an_open_question_goes_with_its_document() {
    let fs = files();
    let mut ed = editor(&fs);
    let page = open(&mut ed, URL);
    ed.web_question(page, 1, ORIGIN, true, camera());
    assert!(prompt(&ed).contains("wants"), "{}", prompt(&ed));
    ed.web_event(
        page,
        WebEvent::State {
            phase: edom_core::WebPhase::Committed,
            url: Some("https://meet.example/".to_owned()),
            title: None,
            loading: true,
            history: vec![URL.to_owned(), "https://meet.example/".to_owned()],
            index: 1,
        },
    );
    assert!(
        ed.minibuffer().is_none(),
        "the question stayed open over another site: {}",
        prompt(&ed)
    );
    assert_eq!(answers(&mut ed), [(1, None)]);
    assert!(
        ed.message()
            .unwrap_or("")
            .contains("asked from a page that has gone"),
        "{:?}",
        ed.message()
    );
}
