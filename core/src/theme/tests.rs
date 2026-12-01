use super::*;

use crate::editor::KeyOutcome;

fn run(ed: &mut Editor, command: &str, args: Vec<Value>) -> KeyOutcome {
    let outcome = ed.run_command_with_args(command, None, args);
    assert!(
        matches!(outcome, KeyOutcome::Ran { .. }),
        "{command}: {outcome:?}"
    );
    outcome
}

fn s(text: &str) -> Value {
    Value::Str(text.into())
}

// spec: engine/faces-themes#R32, engine/faces-themes#R35, engine/faces-themes#R36
// spec: engine/faces-themes#R37, engine/faces-themes#R39
#[test]
fn the_theme_follows_the_system_until_one_is_chosen() {
    let mut ed = Editor::new();
    assert_eq!(ed.theme_choice(), ThemeChoice::Auto);
    assert_eq!(ed.appearance(), Appearance::Light);
    ed.set_system_appearance(Appearance::Dark);
    assert_eq!(ed.appearance(), Appearance::Dark);
    assert_eq!(ed.theme().name, DEFAULT_DARK_THEME);
    run(&mut ed, "load-theme", vec![s("light")]);
    assert_eq!(ed.theme_choice(), ThemeChoice::Light);
    assert_eq!(ed.appearance(), Appearance::Light);
    // The system changing does not change a chosen theme.
    ed.set_system_appearance(Appearance::Light);
    ed.set_system_appearance(Appearance::Dark);
    assert_eq!(ed.appearance(), Appearance::Light);
    run(&mut ed, "load-theme", vec![s(" Auto ")]);
    assert_eq!(ed.appearance(), Appearance::Dark);
    assert_eq!(ed.message(), Some("Theme: auto (dark now: edom-dark)"));
    let failed = ed.run_command_with_args("load-theme", None, vec![s("x")]);
    assert!(matches!(failed, KeyOutcome::Failed { .. }), "{failed:?}");
    assert_eq!(ed.theme_choice(), ThemeChoice::Auto);
}

// spec: engine/faces-themes#R32, engine/faces-themes#R33, engine/faces-themes#R43
#[test]
fn auto_follows_with_the_light_and_dark_theme_used_last() {
    let mut ed = Editor::new();
    run(&mut ed, "load-theme", vec![s("meadow")]);
    run(&mut ed, "load-theme", vec![s("abyss")]);
    assert_eq!(ed.theme_choice(), ThemeChoice::Dark);
    run(&mut ed, "load-theme", vec![s("auto")]);
    ed.set_system_appearance(Appearance::Light);
    assert_eq!(ed.theme().name, "meadow");
    ed.set_system_appearance(Appearance::Dark);
    assert_eq!(ed.theme().name, "abyss");
    run(
        &mut ed,
        "set-auto-themes",
        vec![s("paper"), s("nightshift")],
    );
    assert_eq!(ed.theme().name, "nightshift");
    let wrong = ed.run_command_with_args("set-auto-themes", None, vec![s("ember"), s("paper")]);
    assert!(matches!(wrong, KeyOutcome::Failed { .. }), "{wrong:?}");
}

// spec: engine/faces-themes#R39, engine/faces-themes#R40
#[test]
fn toggling_picks_the_other_appearance() {
    let mut ed = Editor::new();
    ed.set_system_appearance(Appearance::Dark);
    run(&mut ed, "toggle-theme", vec![]);
    assert_eq!(ed.theme_choice(), ThemeChoice::Light);
    run(&mut ed, "toggle-theme", vec![]);
    assert_eq!(ed.theme_choice(), ThemeChoice::Dark);
    assert_eq!(ed.message(), Some("Theme: edom-dark"));
}

// spec: engine/faces-themes#R34, engine/faces-themes#R41
#[test]
fn next_and_previous_go_round_the_cycle() {
    let mut ed = Editor::new();
    // edom-light is not in the cycle: next starts at its start, previous at its end.
    run(&mut ed, "theme-next", vec![]);
    assert_eq!(ed.theme().name, DEFAULT_THEME_CYCLE[0]);
    for name in &DEFAULT_THEME_CYCLE[1..] {
        run(&mut ed, "theme-next", vec![]);
        assert_eq!(ed.theme().name, *name);
    }
    run(&mut ed, "theme-next", vec![]);
    assert_eq!(ed.theme().name, DEFAULT_THEME_CYCLE[0], "round again");
    run(&mut ed, "theme-previous", vec![]);
    assert_eq!(ed.theme().name, DEFAULT_THEME_CYCLE[9]);
    run(&mut ed, "set-theme-cycle", vec![s("paper"), s("ember")]);
    run(&mut ed, "theme-previous", vec![]);
    assert_eq!(ed.theme().name, "ember");
    run(&mut ed, "theme-next", vec![]);
    assert_eq!(ed.theme().name, "paper");
    run(
        &mut ed,
        "set-theme-cycle",
        vec![Value::List(vec![s("beacon")])],
    );
    assert_eq!(ed.theme_cycle(), ["beacon"]);
    let unknown = ed.run_command_with_args("set-theme-cycle", None, vec![s("nope")]);
    assert!(matches!(unknown, KeyOutcome::Failed { .. }), "{unknown:?}");
    assert_eq!(ed.theme_cycle(), ["beacon"]);
}

// spec: engine/faces-themes#R42
#[test]
fn random_picks_another_theme_of_the_cycle() {
    let mut ed = Editor::new();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..60 {
        let before = ed.theme().name.clone();
        run(&mut ed, "theme-random", vec![]);
        let now = ed.theme().name.clone();
        assert_ne!(now, before);
        assert!(DEFAULT_THEME_CYCLE.contains(&now.as_str()), "{now}");
        seen.insert(now);
    }
    assert!(seen.len() > 3, "{seen:?}");
}

// spec: engine/faces-themes#R38
#[test]
fn the_picker_previews_and_c_g_puts_the_theme_back() {
    let mut ed = Editor::new();
    run(&mut ed, "load-theme", vec![s("paper")]);
    run(&mut ed, "load-theme", vec![]);
    let prompt = ed.minibuffer().expect("a prompt");
    let names: Vec<&str> = prompt
        .candidates()
        .iter()
        .map(|c| c.text.as_str())
        .collect();
    assert_eq!(names[0], "paper", "the theme shown first");
    assert!(
        names.contains(&"auto") && names.contains(&"edom-dark"),
        "{names:?}"
    );
    assert_eq!(names.len(), builtin_themes().len() + 1);
    run(&mut ed, "minibuffer-next-candidate", vec![]);
    let previewed = ed.theme().name.clone();
    assert_ne!(previewed, "paper", "moving shows the next candidate");
    assert_eq!(ed.theme_previewed(), Some(previewed.as_str()));
    assert_eq!(ed.theme_chosen(), "paper", "nothing chosen yet");
    run(&mut ed, "minibuffer-next-candidate", vec![]);
    assert_ne!(ed.theme().name, previewed);
    run(&mut ed, "minibuffer-keyboard-quit", vec![]);
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.theme().name, "paper", "C-g puts it back");
    assert_eq!(ed.theme_previewed(), None);
}

// spec: engine/faces-themes#R38, engine/faces-themes#R39
#[test]
fn the_picker_keeps_the_theme_accepted() {
    let mut ed = Editor::new();
    run(&mut ed, "load-theme", vec![]);
    run(&mut ed, "minibuffer-next-candidate", vec![]);
    let previewed = ed.theme().name.clone();
    run(&mut ed, "exit-minibuffer", vec![]);
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.theme().name, previewed);
    assert_eq!(ed.theme_chosen(), previewed);
    assert_eq!(ed.message(), Some(format!("Theme: {previewed}").as_str()));
}

// spec: engine/faces-themes#R22, engine/faces-themes#R27
#[test]
fn every_built_in_theme_reads_and_has_aa_contrast() {
    let themes = builtin_themes();
    assert_eq!(themes.len(), 14);
    let mut problems = Vec::new();
    for theme in themes {
        for problem in theme.contrast_problems() {
            problems.push(format!("{}: {problem}", theme.name));
        }
        assert!(!theme.doc.is_empty(), "{} says what it is for", theme.name);
    }
    assert!(problems.is_empty(), "under 4.5:1:\n{}", problems.join("\n"));
    // The high-contrast one holds every text colour at 7:1.
    let beacon = builtin_theme("beacon").expect("beacon");
    let low: Vec<String> = beacon
        .text_pairs()
        .into_iter()
        .filter(|(_, a, b)| contrast(*a, *b) < 7.0)
        .map(|(what, ..)| what)
        .collect();
    assert!(low.is_empty(), "beacon under 7:1: {low:?}");
}

#[test]
fn the_ten_are_their_own_palettes() {
    let kinds: Vec<Appearance> = DEFAULT_THEME_CYCLE
        .iter()
        .map(|name| builtin_theme(name).expect(name).kind)
        .collect();
    assert!(kinds.iter().filter(|k| **k == Appearance::Dark).count() >= 4);
    assert!(kinds.iter().filter(|k| **k == Appearance::Light).count() >= 4);
    // No two share a background, a cursor or a keyword colour.
    for pick in [
        |t: &ThemeSpec| t.palette.background,
        |t: &ThemeSpec| t.palette.cursor,
        |t: &ThemeSpec| t.face(crate::edom_syntax::Face::Keyword).color,
    ] {
        let mut values: Vec<u32> = DEFAULT_THEME_CYCLE
            .iter()
            .map(|name| pick(&builtin_theme(name).expect(name)))
            .collect();
        values.sort_unstable();
        values.dedup();
        assert_eq!(values.len(), DEFAULT_THEME_CYCLE.len());
    }
}

// spec: engine/faces-themes#R28, engine/faces-themes#R31, engine/faces-themes#R35
#[test]
fn the_owners_themes_are_read_and_bad_ones_refused() {
    let dir = std::env::temp_dir().join(format!("edom-themes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("harbour.theme"),
        "; mine\n(theme \"harbour\" (kind dark) (colors (background \"#101820\") \
         (foreground \"#e0e6ea\") (cursor \"#5fc7d0\")))",
    )
    .unwrap();
    std::fs::write(dir.join("broken.theme"), "(theme \"broken\" (kind dark)").unwrap();
    std::fs::write(
        dir.join("murky.theme"),
        "(theme \"murky\" (kind dark) (colors (background \"#202020\") \
         (foreground \"#404040\") (cursor \"#ff8800\")))",
    )
    .unwrap();
    std::fs::write(dir.join("notes.txt"), "not a theme").unwrap();
    let mut ed = Editor::new();
    assert_eq!(ed.set_themes_dir(&dir), 2);
    let log = ed.message_log();
    assert!(log.contains("broken.theme not loaded"), "{log}");
    assert!(log.contains("Theme murky has text under 4.5:1"), "{log}");
    run(&mut ed, "load-theme", vec![s("harbour")]);
    assert_eq!(ed.theme().name, "harbour");
    assert!(ed.themes().iter().any(|t| t.name == "murky"));
    std::fs::remove_file(dir.join("harbour.theme")).unwrap();
    run(&mut ed, "theme-reload", vec![]);
    // Gone: auto's theme is drawn.
    assert_eq!(ed.theme().name, DEFAULT_LIGHT_THEME);
    std::fs::remove_dir_all(&dir).unwrap();
}

// spec: engine/faces-themes#R44
#[test]
fn italic_constructs_toggle() {
    let mut ed = Editor::new();
    assert!(ed.italic_constructs());
    run(&mut ed, "toggle-italic-constructs", vec![]);
    assert!(!ed.italic_constructs());
    run(&mut ed, "toggle-italic-constructs", vec![Value::Bool(true)]);
    assert!(ed.italic_constructs());
}

// spec: engine/faces-themes#R72
// spec: engine/faces-themes#R76
#[test]
fn only_a_regular_theme_file_is_read_and_at_most_256_kib_of_it() {
    let dir = std::env::temp_dir().join(format!("edom-theme-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A directory, a FIFO (which would block an open for reading), a device that never
    // ends: none is read.
    std::fs::create_dir(dir.join("dir.theme")).unwrap();
    let fifo = dir.join("fifo.theme");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    let zero = dir.join("zero.theme");
    std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
    for path in [dir.join("dir.theme"), zero.clone()] {
        let problem = read_theme_file(&path).unwrap_err();
        assert!(problem.ends_with("not a file; not loaded"), "{problem}");
    }
    if made.is_ok_and(|status| status.success()) {
        let start = std::time::Instant::now();
        let problem = read_theme_file(&fifo).unwrap_err();
        assert!(problem.ends_with("not a file; not loaded"), "{problem}");
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
    let big = dir.join("big.theme");
    std::fs::write(&big, vec![b' '; 256 * 1024 + 1]).unwrap();
    assert!(read_theme_file(&big)
        .unwrap_err()
        .contains("larger than 256 KiB"));
    let bad = dir.join("bad.theme");
    std::fs::write(&bad, [0xff, 0xfe, b'(']).unwrap();
    assert!(read_theme_file(&bad).unwrap_err().contains("valid UTF-8"));
    let good = dir.join("good.theme");
    std::fs::write(&good, "(theme \"good\")").unwrap();
    assert_eq!(read_theme_file(&good).unwrap(), "(theme \"good\")");
    // The editor reads the directory without blocking on any of them.
    let mut ed = Editor::new();
    let _ = ed.set_themes_dir(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
}
