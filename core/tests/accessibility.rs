//! What a frame exposes to the accessibility API (VoiceOver): the text around point with
//! its selection and insertion point, the mode line, the echo area, and a secret prompt
//! with no value (spec/shell/app.md#R114 to #R119).

use edom_core::accessibility::{ACCESSIBLE_CHARS, ACCESSIBLE_LINES};
use edom_core::{AfterPrompt, Editor, Op, Prompt, TxnSource};

fn editor(text: &str, point: usize) -> Editor {
    let mut ed = Editor::new();
    let insert = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, point).unwrap();
    ed
}

/// The buffer's text, the insertion point in UTF-16 units (an emoji is two), its line, the
/// region as the selection, and the echo area's message.
// spec: shell/app#R114, shell/app#R116
#[test]
fn the_text_point_selection_and_echo_area_are_exposed() {
    let mut ed = editor("one\n😀two\nthree", 6);
    let view = ed.accessible_view();
    assert_eq!(view.text, "one\n😀two\nthree");
    assert_eq!(view.label, ed.buffer_name(1).unwrap());
    // "one\n" is 4 units, the emoji 2, then 't': point 6 (characters) is 7 units in.
    assert_eq!(view.selection, (7, 0));
    assert_eq!(view.insertion_line, 1);
    ed.push_mark(1, 0, true);
    let view = ed.accessible_view();
    assert_eq!(view.selection, (0, 7));
    ed.set_message("Saved");
    assert_eq!(ed.accessible_view().echo, "Saved");
    assert!(!ed.accessible_view().echo_secret);
}

/// Only the lines around point are exposed, so that a large buffer costs no more.
// spec: shell/app#R117
#[test]
fn only_the_lines_around_point_are_exposed() {
    let lines: Vec<String> = (0..1000).map(|i| format!("line {i}")).collect();
    let text = lines.join("\n");
    let point = text.find("line 500").unwrap();
    let ed = editor(&text, point);
    let view = ed.accessible_view();
    assert!(view
        .text
        .starts_with(&format!("line {}", 500 - ACCESSIBLE_LINES)));
    assert!(view
        .text
        .ends_with(&format!("line {}", 500 + ACCESSIBLE_LINES)));
    assert_eq!(view.insertion_line, ACCESSIBLE_LINES);
    assert!(view.text.chars().count() <= ACCESSIBLE_CHARS);
    // One very long line is cut around point.
    let long = "x".repeat(ACCESSIBLE_CHARS * 3);
    let ed = editor(&long, ACCESSIBLE_CHARS + 10);
    let view = ed.accessible_view();
    assert_eq!(view.text.chars().count(), ACCESSIBLE_CHARS);
    assert_eq!(view.selection, (ACCESSIBLE_CHARS / 2, 0));
}

/// A secret prompt is a secure field: its question is said, its input never.
// spec: shell/app#R114, shell/app#R118, input/minibuffer#R97
#[test]
fn a_secret_prompt_exposes_its_question_and_never_its_input() {
    let mut ed = editor("text", 0);
    ed.prompt(Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done)).secret())
        .unwrap();
    let minibuffer = ed.minibuffer_buffer().unwrap();
    let insert = Op::Insert {
        pos: 0,
        text: "not-a-real-secret".to_owned(),
    };
    ed.apply_ops(minibuffer, &[insert], TxnSource::Native, None)
        .unwrap();
    let view = ed.accessible_view();
    assert!(view.echo_secret);
    assert_eq!(view.echo, "Password: ");
    assert!(!view.text.contains("not-a-real-secret"));
    assert!(!view.mode_line.contains("not-a-real-secret"));
    assert!(ed.abort_prompt());
    // An ordinary prompt shows its question and input.
    ed.prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    let minibuffer = ed.minibuffer_buffer().unwrap();
    let insert = Op::Insert {
        pos: 0,
        text: "Ada".to_owned(),
    };
    ed.apply_ops(minibuffer, &[insert], TxnSource::Native, None)
        .unwrap();
    let view = ed.accessible_view();
    assert_eq!(view.echo, "Name: Ada");
    assert!(!view.echo_secret);
}
