//! Completion at point (spec/packages/model.md R72 to R76): a toy package's completion
//! function, driven through the core's front end by keys.

use std::time::Duration;

use edom_api::completion::{
    Completion, CompletionCandidate, CompletionExit, CompletionReply, CompletionTrigger,
};
use edom_api::host::Host;
use edom_api::package::{Manifest, NativePackage};
use edom_api::{BufferId, Ed, WireError};
use edom_core::Editor;
use edom_test_support::{keys, type_str};

/// What the toy was asked and told, and how it answers.
#[derive(Default)]
struct Toy {
    asked: Vec<CompletionTrigger>,
    /// Answer later instead of at once.
    later: bool,
    cancels: usize,
    exits: Vec<CompletionExit>,
}

fn toy<'e>(ed: &'e mut Ed<'_>) -> &'e mut Toy {
    ed.package_state_or_default::<Toy>()
}

/// Where the word before point starts.
fn word_start(ed: &Ed, buffer: BufferId) -> usize {
    let leaf = ed.buffer(buffer).expect("buffer");
    let mut start = leaf.point();
    while start > 0 && leaf.char_at(start - 1).is_some_and(char::is_alphanumeric) {
        start -= 1;
    }
    start
}

fn words(ed: &Ed, buffer: BufferId) -> Completion {
    let candidates = ["abc", "abd", "abxyz"]
        .into_iter()
        .map(|w| CompletionCandidate::new(w).annotation(format!("{} letters", w.len())))
        .collect();
    Completion::new(buffer, word_start(ed, buffer), candidates, "toy")
}

fn complete(
    ed: &mut Ed,
    buffer: BufferId,
    trigger: CompletionTrigger,
) -> Result<CompletionReply, WireError> {
    toy(ed).asked.push(trigger);
    if toy(ed).later {
        return Ok(CompletionReply::Later);
    }
    Ok(CompletionReply::Now(words(ed, buffer)))
}

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    toy(ed);
    ed.add_completion_function(
        "toy",
        complete,
        Some(|ed| toy(ed).cancels += 1),
        Some(|ed, exit| toy(ed).exits.push(exit)),
    );
    Ok(())
}

fn editor() -> Editor {
    let mut ed = Editor::new();
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || Manifest::new("toy", "1", "Completes three words for the tests"),
            enable,
            disable: None,
            on_set: None,
        },
    );
    ed.set_completion_idle_delay(Duration::from_millis(5));
    ed
}

fn asked(ed: &Editor) -> Vec<CompletionTrigger> {
    ed.view().package_state::<Toy>().unwrap().asked.clone()
}

fn labels(ed: &Editor) -> Option<Vec<String>> {
    ed.completion_session()
        .map(|s| s.labels().into_iter().map(str::to_owned).collect())
}

// spec: packages/model#R72, packages/model#R74, packages/model#R75
#[test]
fn a_completion_function_is_asked_after_typing_and_its_candidates_narrow() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    // One character is not enough.
    type_str(&mut ed, "a");
    assert!(asked(&ed).is_empty());
    assert!(ed.completion_session().is_none());
    type_str(&mut ed, "b");
    assert_eq!(
        asked(&ed),
        [CompletionTrigger::Idle(Duration::from_millis(5))]
    );
    assert_eq!(labels(&ed).unwrap(), ["abc", "abd", "abxyz"]);
    let session = ed.completion_session().unwrap();
    assert_eq!(session.function(), "toy");
    // In a popup at the start of the word, the first selected, the layer's keys on.
    let popup = ed.popup().unwrap();
    assert_eq!(
        (popup.buffer, popup.anchor, popup.selected),
        (buffer, 0, Some(0))
    );
    assert_eq!(popup.rows[0].annotation, "3 letters");
    let key = "C-n".parse().unwrap();
    assert_eq!(
        ed.describe_key(&key).map(|d| d.command).as_deref(),
        Some("company-select-next")
    );
    // Typing narrows; a candidate that is what is typed, alone, closes the session.
    type_str(&mut ed, "x");
    assert_eq!(labels(&ed).unwrap(), ["abxyz"]);
    keys(&mut ed, "DEL");
    assert_eq!(labels(&ed).unwrap(), ["abc", "abd", "abxyz"]);
    type_str(&mut ed, "c");
    assert!(ed.completion_session().is_none());
    assert!(ed.popup().is_none());
    // Nothing matches: closed. Point before the start: closed.
    keys(&mut ed, "C-M-i");
    assert!(ed.completion_session().is_none(), "abc alone is typed");
    type_str(&mut ed, " ab");
    assert!(ed.completion_session().is_some());
    type_str(&mut ed, "q");
    assert!(ed.completion_session().is_none());
    keys(&mut ed, "DEL");
    keys(&mut ed, "C-M-i");
    assert!(ed.completion_session().is_some());
    keys(&mut ed, "C-b");
    keys(&mut ed, "C-b");
    keys(&mut ed, "C-b");
    assert!(ed.completion_session().is_none());
    assert_eq!(
        ed.describe_key(&key).map(|d| d.command).as_deref(),
        Some("next-line")
    );
}

// spec: packages/model#R76
#[test]
fn accepting_replaces_what_was_typed_records_the_pick_and_calls_the_exit() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    type_str(&mut ed, "ab");
    keys(&mut ed, "C-p");
    assert_eq!(ed.popup().unwrap().selected, Some(2), "wraps round");
    keys(&mut ed, "C-n");
    keys(&mut ed, "C-n");
    assert_eq!(ed.popup().unwrap().selected, Some(1));
    keys(&mut ed, "RET");
    assert_eq!(ed.text(), "abd");
    assert!(ed.completion_session().is_none());
    assert!(ed.popup().is_none());
    let exits = ed.view().package_state::<Toy>().unwrap().exits.clone();
    assert_eq!(
        exits,
        [CompletionExit {
            buffer,
            candidate: 1,
            start: 0,
            end: 3
        }]
    );
    // One undo step takes the candidate back to what was typed.
    assert!(ed.undo());
    assert_eq!(ed.text(), "ab");
    // RET is RET again; the pick leads its tier next time.
    keys(&mut ed, "C-e");
    keys(&mut ed, "RET");
    assert_eq!(ed.text(), "ab\n");
    type_str(&mut ed, "ab");
    assert_eq!(labels(&ed).unwrap(), ["abd", "abc", "abxyz"]);
    keys(&mut ed, "C-g");
    assert!(ed.completion_session().is_none());
    assert_eq!(ed.text(), "ab\nab");
}

// spec: packages/model#R72, packages/model#R73, packages/model#R74, packages/model#R75
#[test]
fn candidates_promised_for_later_are_offered_or_given_up() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    ed.api().package_state_mut::<Toy>().unwrap().later = true;
    type_str(&mut ed, " ab");
    assert_eq!(asked(&ed).len(), 1);
    assert!(ed.completion_session().is_none());
    // The answer comes: offered.
    let offer = words(&ed.view(), buffer);
    ed.api().completion_offer("toy", offer.clone());
    assert_eq!(labels(&ed).unwrap(), ["abc", "abd", "abxyz"]);
    // A command that types nothing tells the function to give up.
    let cancels = ed.view().package_state::<Toy>().unwrap().cancels;
    keys(&mut ed, "C-a");
    assert_eq!(
        ed.view().package_state::<Toy>().unwrap().cancels,
        cancels + 1
    );
    assert!(ed.completion_session().is_none(), "point left the start");
    // An offer for a buffer not current is dropped.
    let other = ed.create_buffer("other");
    ed.api().completion_offer(
        "toy",
        Completion {
            buffer: other,
            ..offer.clone()
        },
    );
    assert!(ed.completion_session().is_none());
    // At once, with C-M-i; the session goes with the package.
    keys(&mut ed, "C-e");
    keys(&mut ed, "C-M-i");
    assert_eq!(asked(&ed).last(), Some(&CompletionTrigger::Now));
    ed.api().completion_offer("toy", offer);
    assert!(ed.completion_session().is_some());
    ed.package_disable("toy").unwrap();
    assert!(ed.completion_session().is_none());
    assert!(ed.popup().is_none());
    keys(&mut ed, "C-M-i");
    assert!(ed.completion_session().is_none(), "its function went too");
}
