//! Every built-in theme's contrast: every colour text is drawn in, on every background it is
//! drawn on, at WCAG AA's 4.5:1 or more (decisions 0019 and 0033). The core checks the
//! pairs of the palette ([`edom_core::ThemeSpec::text_pairs`]); this checks them as the
//! renderer has them, with what it makes itself.

use super::*;

pub(super) fn contrast(a: u32, b: u32) -> f64 {
    edom_core::contrast(a, b)
}

fn rgb(c: Color) -> u32 {
    let [r, g, b, _] = c.to_rgba8().to_u8_array();
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Every face defined in an editor with every package enabled: the core's and the
/// packages' (decision 0149), each checked on every theme.
fn every_face() -> Vec<edom_core::FaceSpec> {
    let mut ed = edom_dist::editor();
    for info in ed.packages() {
        let _ = ed.package_enable(&info.name);
    }
    ed.face_specs()
}

/// Read the colour of custom property `name` out of a generated stylesheet.
fn property(css: &str, name: &str) -> u32 {
    let start = css.find(&format!("{name}: #")).expect(name) + name.len() + 3;
    u32::from_str_radix(&css[start..start + 6], 16).expect("hex")
}

/// What the renderer draws text in, on what, for `theme`.
fn pairs_of(theme: &Theme) -> Vec<(String, u32, u32)> {
    let (bg, fg) = (theme.background, theme.foreground);
    let faces = FaceColors::from_theme(theme);
    let table = edom_core::FaceTable::resolve(&every_face(), &theme.spec, true);
    let css = theme_css(theme);
    let palette = theme.palette();
    let mut pairs: Vec<(String, u32, u32)> = vec![
        ("text".into(), fg, bg),
        ("text in the selection".into(), fg, theme.selection),
        ("under the cursor".into(), theme.cursor_text, theme.cursor),
        (
            "echo area".into(),
            theme.echo_foreground,
            theme.echo_background,
        ),
        (
            "mode line".into(),
            property(&css, "--mode-line-foreground"),
            property(&css, "--mode-line-background"),
        ),
        (
            "inactive mode line".into(),
            property(&css, "--mode-line-inactive-foreground"),
            property(&css, "--mode-line-inactive"),
        ),
        (
            "dim in the echo area".into(),
            property(&css, "--dim"),
            theme.echo_background,
        ),
        (
            "which-key's keys".into(),
            property(&css, "--key"),
            theme.echo_background,
        ),
        ("popup".into(), fg, palette.popup_background),
        (
            "popup annotation".into(),
            palette.dim,
            palette.popup_background,
        ),
    ];
    for face in Face::ALL {
        pairs.push((format!("{face:?}"), theme.face(face), bg));
        pairs.push((
            format!("{face:?} in a popup"),
            theme.face(face),
            palette.popup_background,
        ));
    }
    // Each face in its colour on what it is drawn on: its background, else the theme's.
    for (name, face) in table.iter() {
        // The mode line's are drawn on it, and checked there (`ThemeSpec::text_pairs`).
        if name.starts_with("mode-line-") {
            continue;
        }
        let under = face.background.unwrap_or(bg);
        let text = face.foreground.unwrap_or(fg);
        pairs.push((format!("the face {name}"), text, under));
    }
    pairs.push((
        "the current line's number".into(),
        rgb(faces.line_number_current),
        bg,
    ));
    if let Some(page) = page_css(theme) {
        let hex = |at: &str| {
            let start = page.find(at).expect(at) + at.len();
            u32::from_str_radix(&page[start..start + 6], 16).expect("hex")
        };
        assert_eq!(hex("html { color: #"), fg);
        assert_eq!(hex("background-color: #"), bg);
        pairs.push(("a link in a page".into(), hex("a:link { color: #"), bg));
        pairs.push(("a list marker in a page".into(), hex("img { color: #"), bg));
    }
    pairs
}

// spec: engine/faces-themes#R27, engine/faces-themes#R48
#[test]
fn every_text_face_of_every_built_in_theme_has_aa_contrast() {
    let mut low = Vec::new();
    for spec in edom_core::builtin_themes() {
        let theme = Theme::from_spec(spec.clone());
        let pairs = pairs_of(&theme);
        assert!(pairs.len() > 60, "{} pairs", pairs.len());
        for (what, text, under) in pairs {
            if contrast(text, under) < 4.5 {
                low.push(format!(
                    "{}: {what}: {text:06x} on {under:06x} is {:.2}:1",
                    theme.name(),
                    contrast(text, under)
                ));
            }
        }
        for problem in spec.contrast_problems() {
            low.push(format!("{}: {problem}", theme.name()));
        }
    }
    assert!(low.is_empty(), "under 4.5:1:\n{}", low.join("\n"));
}

/// Line numbers recede on purpose: at 3:1 (WCAG's AA for large text) or more, and quieter
/// than the current line's, which is checked at 4.5:1 above (EN-0018).
// spec: engine/faces-themes#R27, engine/rendering#R47
#[test]
fn line_numbers_of_every_built_in_theme_read_and_recede() {
    let mut low = Vec::new();
    for spec in edom_core::builtin_themes() {
        let theme = Theme::from_spec(spec.clone());
        let faces = FaceColors::from_theme(&theme);
        let (number, current) = (rgb(faces.line_number), rgb(faces.line_number_current));
        let bg = theme.background;
        let (quiet, loud) = (contrast(number, bg), contrast(current, bg));
        if quiet < 3.0 || quiet >= loud {
            low.push(format!(
                "{}: line numbers {number:06x} at {quiet:.2}:1, the current one {current:06x} at \
                 {loud:.2}:1",
                theme.name()
            ));
        }
    }
    assert!(low.is_empty(), "{}", low.join("\n"));
}

#[test]
fn a_dark_theme_is_dark_and_its_terminals_take_its_colours() {
    let theme = Theme::dark();
    assert!(theme.is_dark() && !Theme::light().is_dark());
    let terminal = edom_core::dark_terminal_colors();
    let cell =
        |c: edom_terminal::GridRgb| (u32::from(c.0) << 16) | (u32::from(c.1) << 8) | u32::from(c.2);
    assert_eq!(cell(terminal.background), theme.background);
    assert_eq!(cell(terminal.foreground), theme.foreground);
}

// spec: engine/faces-themes#R48
#[test]
fn the_light_theme_has_no_page_sheet() {
    let light = Theme::light();
    assert_eq!(light, Theme::default());
    assert_eq!(page_css(&light), None);
    // A light theme on paper rather than white styles plain pages.
    assert!(page_css(&Theme::named("paper").unwrap()).is_some());
}

// spec: engine/faces-themes#R47
#[test]
fn a_themes_own_rules_follow_its_colours() {
    let ember = Theme::named("ember").unwrap();
    let css = theme_css(&ember);
    let colours = css.find("--cursor:").unwrap();
    let rules = css
        .find("border-top")
        .expect("ember's mode line has a top edge");
    assert!(colours < rules);
    assert_eq!(property(&css, "--cursor"), ember.cursor);
}
