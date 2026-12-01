//! The kill ring and the system clipboard (P-09): what comes from the pasteboard marked as
//! not for keeping is yanked once and dropped, edom's writes of it are marked concealed,
//! and with yanks only, deleted text stays in edom.

use std::sync::Arc;

use edom_core::{ClipboardWrite, Editor, KeySeq, MemNet, Op, TxnSource, Value};

fn editor(text: &str, evil: bool) -> Editor {
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, 0).unwrap();
    ed.set_evil(evil);
    ed
}

fn key(ed: &mut Editor, keys: &str) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

fn written(ed: &mut Editor) -> Option<(String, bool)> {
    ed.clipboard_write()
        .map(|ClipboardWrite { text, concealed }| (text, concealed))
}

// spec: input/emacs-editing#R29
#[test]
fn a_concealed_item_is_yanked_once_and_never_written_back() {
    let mut ed = editor("one\n", false);
    key(&mut ed, "C-k");
    assert_eq!(written(&mut ed), Some(("one".to_owned(), false)));
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    assert_eq!(written(&mut ed), None, "it came from the pasteboard");
    key(&mut ed, "C-y");
    assert_eq!(ed.text(), "hunter2\n");
    assert!(!ed.kill_ring().iter().any(|kill| kill == "hunter2"));
    // Taking it off the ring does not put the older kill on the pasteboard.
    assert_eq!(written(&mut ed), None);
    key(&mut ed, "C-y");
    assert_eq!(ed.text(), "hunter2one\n");

    // Not yanked, it goes when something else is killed.
    ed.clipboard_arrived_marked("otp 123456".to_owned(), true);
    key(&mut ed, "C-a C-k");
    assert!(!ed.kill_ring().iter().any(|kill| kill == "otp 123456"));
    // An item that is not marked stays, as before.
    ed.clipboard_arrived("plain".to_owned());
    key(&mut ed, "C-y");
    assert!(ed.kill_ring().iter().any(|kill| kill == "plain"));
}

// spec: input/emacs-editing#R29
#[test]
fn killing_a_concealed_text_again_writes_it_concealed() {
    let mut ed = editor("", false);
    ed.clipboard_arrived_marked("s3cret-token".to_owned(), true);
    key(&mut ed, "C-y");
    assert_eq!(ed.text(), "s3cret-token");
    key(&mut ed, "C-a C-k");
    assert_eq!(written(&mut ed), Some(("s3cret-token".to_owned(), true)));
    // Other text is written plainly.
    key(&mut ed, "a b c C-a C-k");
    assert_eq!(written(&mut ed), Some(("abc".to_owned(), false)));
}

// spec: input/emacs-editing#R29
#[test]
fn with_yanks_only_deleted_text_stays_in_edom() {
    let mut ed = editor("alpha\nbeta\n", true);
    key(&mut ed, "y y");
    assert_eq!(written(&mut ed), Some(("alpha\n".to_owned(), false)));
    ed.run_command_with_args(
        "set-clipboard-yanks-only",
        None,
        vec![Value::Str("yes".to_owned())],
    );
    assert!(ed.clipboard_yanks_only());
    key(&mut ed, "d d");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("alpha\n"));
    assert_eq!(written(&mut ed), None, "a deletion stays in the kill ring");
    key(&mut ed, "y y");
    assert_eq!(written(&mut ed), Some(("beta\n".to_owned(), false)));
    key(&mut ed, "x");
    assert_eq!(written(&mut ed), None);
    ed.run_command_with_args(
        "set-clipboard-yanks-only",
        None,
        vec![Value::Str("no".to_owned())],
    );
    key(&mut ed, "x");
    assert_eq!(written(&mut ed), Some(("e".to_owned(), false)));
}

// spec: input/emacs-editing#R29
#[test]
fn yanks_only_is_on_by_itself_while_a_private_page_is_open() {
    let mut ed = editor("alpha\n", false);
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    assert!(!ed.clipboard_yanks_only());
    let scratch = ed.current_buffer();
    let bank = ed
        .browse_in_profile("https://bank.example/", "private")
        .unwrap();
    assert!(ed.clipboard_yanks_only());
    ed.switch_to_buffer(scratch).unwrap();
    key(&mut ed, "C-k");
    assert_eq!(written(&mut ed), None);
    ed.remove_buffer(bank).unwrap();
    assert!(!ed.clipboard_yanks_only());
}

/// A password pasted into an ordinary prompt is given to the prompt's command but kept
/// nowhere an answer is kept: not its history, not the `:` register
/// (spec/input/minibuffer.md D-M1).
// spec: input/minibuffer#R99
#[test]
fn a_pasted_secret_is_kept_in_no_prompt_history() {
    use edom_core::{AfterPrompt, Prompt};
    let mut ed = editor("", false);
    let got = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen = got.clone();
    ed.prompt(
        Prompt::call("Token: ", move |_, answer| {
            *seen.lock().unwrap() = answer.to_owned();
            Ok(AfterPrompt::Done)
        })
        .history("token-history"),
    )
    .unwrap();
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    key(&mut ed, "C-y RET");
    assert_eq!(*got.lock().unwrap(), "hunter2", "the command still gets it");
    assert!(ed.prompt_history("token-history").is_empty());
    // What is typed is kept as before.
    ed.prompt(Prompt::call("Token: ", |_, _| Ok(AfterPrompt::Done)).history("token-history"))
        .unwrap();
    key(&mut ed, "a b RET");
    assert_eq!(ed.prompt_history("token-history"), ["ab"]);

    // The ex line: not the `:` register.
    let mut ed = editor("abc", true);
    key(&mut ed, ":");
    ed.clipboard_arrived_marked("s/a/X/".to_owned(), true);
    key(&mut ed, "C-r + RET");
    assert_eq!(ed.text(), "Xbc");
    assert_eq!(ed.evil_get_register(':').unwrap(), None);
}
