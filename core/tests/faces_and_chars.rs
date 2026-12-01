//! Faces (`describe-face`, `list-faces-display`), characters by their Unicode names
//! (`insert-char`, the input methods' popup) and the kill ring's times (decision 0087).
//! marginalia's annotations of them are tested in packages/marginalia.

use edom_core::{Editor, InputMethod, InputTable, KeyChord, KeyOutcome, KeySeq, Value};

fn keys(ed: &mut Editor, seq: &str) {
    let seq: KeySeq = seq.parse().unwrap();
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn ran(outcome: KeyOutcome) {
    assert!(
        !matches!(outcome, KeyOutcome::Failed { .. }),
        "the command failed: {outcome:?}"
    );
}

// spec: core/text#R40, engine/faces-themes#R13
#[test]
fn describe_face_reads_a_face_and_says_how_the_theme_draws_it() {
    let mut ed = Editor::new();
    ran(ed.run_command("describe-face", None));
    let prompt = ed.minibuffer().expect("a face prompt");
    assert_eq!(prompt.category().map(|c| c.name()), Some("face"));
    type_str(&mut ed, "keyword");
    keys(&mut ed, "RET");
    let help = ed.help_text().expect("*Help*");
    let keyword = ed.face("keyword").unwrap();
    assert!(help.starts_with("Face: keyword"), "{help}");
    assert!(help.contains(&keyword.colors()), "{help}");
    let error = ed.run_command_with_args("describe-face", None, vec![Value::Str("nope".into())]);
    assert!(matches!(error, KeyOutcome::Failed { .. }));
}

// spec: core/text#R36, core/text#R41, engine/faces-themes#R15
#[test]
fn list_faces_display_draws_a_sample_in_each_face() {
    let mut ed = Editor::new();
    ran(ed.run_command("list-faces-display", None));
    let buffer = ed.current_buffer();
    assert_eq!(ed.buffer_name(buffer), Some("*Faces*"));
    assert_eq!(ed.major_mode(buffer), Some("help-mode"));
    let text = ed.buffer(buffer).unwrap().text();
    let faces = ed.faces();
    assert_eq!(text.lines().count(), faces.len());
    let spans = ed.buffer(buffer).unwrap().prop_spans("face").to_vec();
    assert_eq!(spans.len(), faces.len());
    for (span, face) in spans.iter().zip(&faces) {
        assert_eq!(span.value, Value::Str(face.name.to_owned()));
        let sample: String = text
            .chars()
            .skip(span.start)
            .take(span.end - span.start)
            .collect();
        assert!(sample.starts_with("abcdefghijklm"), "{sample}");
    }
    assert!(text.contains("diff-added"), "{text}");
}

// spec: core/text#R42
#[test]
fn insert_char_reads_a_unicode_name_or_a_code_and_takes_a_count() {
    let mut ed = Editor::new();
    ed.set_evil(false);
    let seq: KeySeq = "C-x 8 RET".parse().unwrap();
    assert_eq!(
        ed.describe_key(&seq).map(|d| d.command).as_deref(),
        Some("insert-char")
    );
    keys(&mut ed, "C-x 8 RET");
    let prompt = ed.minibuffer().expect("a prompt of names");
    assert_eq!(prompt.category().map(|c| c.name()), Some("unicode-name"));
    type_str(&mut ed, "RIGHTWARDS ARROW");
    keys(&mut ed, "RET");
    assert_eq!(ed.text(), "→");
    ran(ed.run_command_with_args("insert-char", Some(3), vec![Value::Str("3bb".into())]));
    assert_eq!(ed.text(), "→λλλ");
    // The count is kept through the prompt; one undo step takes all of it away.
    ed.run_command("insert-char", Some(2));
    type_str(&mut ed, "#x2200");
    keys(&mut ed, "RET");
    assert_eq!(ed.text(), "→λλλ∀∀");
    ran(ed.run_command("undo", None));
    assert_eq!(ed.text(), "→λλλ");
}

#[test]
fn the_input_methods_popup_names_each_character() {
    let mut ed = Editor::new();
    ed.set_evil(false);
    ed.set_input_table_of(
        InputMethod::TEX,
        InputTable::from_pairs([
            ("\\r", vec!["→", "⇒"]),
            ("\\to", vec!["→"]),
            ("\\top", vec!["⊤"]),
            ("\\lr", vec!["<->"]),
        ]),
    );
    let buffer = ed.current_buffer();
    ed.activate_input_method(buffer, InputMethod::TEX).unwrap();
    type_str(&mut ed, "\\r");
    let popup = ed.popup().expect("the popup");
    assert_eq!(popup.rows[0].annotation, "1  rightwards arrow");
    assert_eq!(popup.rows[1].annotation, "2  rightwards double arrow");
    keys(&mut ed, "C-g");
    type_str(&mut ed, " \\t");
    // While the keys have no translation, the longer keys' first ones, named.
    let popup = ed.popup().expect("the popup");
    assert!(
        popup
            .rows
            .iter()
            .any(|r| r.annotation == "\\to  rightwards arrow"),
        "{:?}",
        popup.rows
    );
}

// spec: engine/faces-themes#R64
#[test]
fn describe_theme_reads_a_theme_and_lists_its_colours() {
    let mut ed = Editor::new();
    ran(ed.run_command("describe-theme", None));
    let prompt = ed.minibuffer().expect("a theme prompt");
    assert_eq!(prompt.category().map(|c| c.name()), Some("theme"));
    type_str(&mut ed, "ember");
    keys(&mut ed, "RET");
    let help = ed.help_text().expect("*Help*");
    let ember = ed.theme_named("ember").unwrap();
    assert!(help.starts_with("Theme: ember"), "{help}");
    assert!(help.contains(&ember.doc), "{help}");
    assert!(help.contains("A dark theme, built in."), "{help}");
    let background = format!("#{:06x}", ember.palette.background);
    assert!(
        help.lines()
            .any(|l| l.trim_start().starts_with("background ") && l.ends_with(&background)),
        "{help}"
    );
    assert!(help.contains("variable-builtin"), "{help}");
    let error = ed.run_command_with_args("describe-theme", None, vec![Value::Str("nope".into())]);
    assert!(matches!(error, KeyOutcome::Failed { .. }));
}

// spec: engine/faces-themes#R14
#[test]
fn a_faces_colours_are_said_in_words() {
    let face = edom_core::FaceInfo {
        name: "f".into(),
        doc: String::new(),
        color: Some(0x11_2233),
        background: Some(0xAA_BBCC),
        italic: true,
        bold: true,
        package: None,
    };
    assert_eq!(face.colors(), "#112233 on #aabbcc italic bold");
    let plain = edom_core::FaceInfo {
        color: None,
        background: None,
        italic: false,
        bold: false,
        ..face
    };
    assert_eq!(plain.colors(), "the text's own");
}
