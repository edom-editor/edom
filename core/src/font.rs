//! The font text is drawn in, and how large (decision 0032).
//!
//! The core holds the setting: a family (none: the engine's own list, Menlo first), a size
//! in points, a weight and extra pixels between lines (`line-spacing`). The session keeps
//! it. The engine reads [`Editor::font`] and draws.
//!
//! Text is scaled in steps of 1.2, as Emacs's `text-scale-adjust`: per buffer
//! (`C-x C-=`, `C-x C--`, `C-x C-0`), which scales that buffer's text in every window
//! that shows it, and for the whole frame (`s-=`, `s--`, `s-0`, where a page's own keys
//! zoom the page instead), which scales everything: buffers, terminals, mode lines, the
//! minibuffer, which-key and popups.
//!
//! The families `set-font` offers are the monospaced ones the front end found on the
//! system ([`Editor::set_font_families`]); any installed family can be typed.

use std::collections::HashMap;

use edom_protocol::{BufferId, Value, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::package::SettingKind;
use crate::settings::spec;

/// The size text is drawn at until another is set, in points: an Emacs `default` face
/// height of 140.
pub const DEFAULT_FONT_POINTS: f32 = 14.0;

/// Each step of text scaling multiplies the size by this (`text-scale-mode-step`).
pub const TEXT_SCALE_STEP: f32 = 1.2;

/// Text scaling goes this many steps each way at most.
pub const MAX_TEXT_SCALE: i32 = 8;

/// The font setting.
#[derive(Debug, Clone, PartialEq)]
pub struct FontSetting {
    /// The family by name; `None` is the engine's own list.
    pub family: Option<String>,
    /// The size in points (logical pixels).
    pub points: f32,
    /// 100 to 900; 400 is regular.
    pub weight: u16,
    /// Pixels (at scale 1) added between lines.
    pub line_spacing: u16,
}

impl Default for FontSetting {
    fn default() -> FontSetting {
        FontSetting {
            family: None,
            points: DEFAULT_FONT_POINTS,
            weight: 400,
            line_spacing: 0,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Fonts {
    setting: FontSetting,
    /// The frame's text scale in steps.
    frame: i32,
    /// Each buffer's text scale in steps, when not 0.
    buffers: HashMap<BufferId, i32>,
    /// The monospaced families installed, as the front end found them.
    families: Vec<String>,
    /// Changes when anything above does, for the engine to notice.
    generation: u64,
    /// An init file set the font while it loaded: the session's does not replace it.
    pub(crate) init_chose: bool,
}

/// The factor `steps` of text scaling make.
pub fn text_scale_factor(steps: i32) -> f32 {
    TEXT_SCALE_STEP.powi(steps.clamp(-MAX_TEXT_SCALE, MAX_TEXT_SCALE))
}

/// A weight by number (100 to 900) or name (`light`, `regular`, `bold`...).
pub fn parse_weight(text: &str) -> Option<u16> {
    let text = text.trim().to_ascii_lowercase();
    let named = match text.as_str() {
        "thin" | "hairline" => 100,
        "extralight" | "extra-light" | "ultralight" => 200,
        "light" => 300,
        "regular" | "normal" | "book" => 400,
        "medium" => 500,
        "semibold" | "semi-bold" | "demibold" => 600,
        "bold" => 700,
        "extrabold" | "extra-bold" | "heavy" => 800,
        "black" => 900,
        number => {
            return number
                .parse::<u16>()
                .ok()
                .filter(|w| (1..=1000).contains(w))
        }
    };
    Some(named)
}

fn number(value: &Value) -> Option<f32> {
    match value {
        Value::Int(n) => Some(*n as f32),
        Value::Str(s) => s.trim().parse::<f32>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn bad(message: impl Into<String>) -> WireError {
    WireError::new(BAD_INPUT, message)
}

impl Editor {
    /// The font setting.
    pub fn font(&self) -> &FontSetting {
        &self.fonts.setting
    }

    /// Set the font: its four settings (`font`, `font-size`, `font-weight`,
    /// `line-spacing`). A change is a change to the session.
    pub fn set_font(&mut self, setting: FontSetting) {
        let family = setting
            .family
            .map(|f| f.trim().to_owned())
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| DEFAULT_FAMILY.to_owned());
        for (name, value) in [
            (FONT, Value::Str(family)),
            (FONT_SIZE, points_value(setting.points.clamp(4.0, 200.0))),
            (
                FONT_WEIGHT,
                Value::Int(i64::from(setting.weight.clamp(100, 900))),
            ),
            (
                LINE_SPACING,
                Value::Int(i64::from(setting.line_spacing.min(64))),
            ),
        ] {
            if self.setting_value(name).as_ref() != Some(&value) {
                let _ = self.set_setting(name, value);
            }
        }
    }

    /// The font as its settings say, for the engine.
    fn font_from_settings(&self) -> FontSetting {
        let family = self
            .setting_str_in(FONT, None)
            .map(|f| f.trim().to_owned())
            .filter(|f| !f.is_empty() && f != DEFAULT_FAMILY);
        let points = self
            .setting_value(FONT_SIZE)
            .as_ref()
            .and_then(number)
            .unwrap_or(DEFAULT_FONT_POINTS);
        let weight = match self.setting_value(FONT_WEIGHT) {
            Some(Value::Int(n)) => u16::try_from(n).ok(),
            Some(Value::Str(s)) => parse_weight(&s),
            _ => None,
        }
        .unwrap_or(400);
        let spacing = self.setting_int_in(LINE_SPACING, None).unwrap_or(0);
        FontSetting {
            family,
            points: points.clamp(4.0, 200.0),
            weight: weight.clamp(100, 900),
            line_spacing: u16::try_from(spacing.clamp(0, 64)).unwrap_or(0),
        }
    }

    /// The size the frame's text is drawn at: the font's, scaled by the frame's steps.
    pub fn font_points(&self) -> f32 {
        self.fonts.setting.points * text_scale_factor(self.fonts.frame)
    }

    /// The frame's text scale in steps.
    pub fn frame_text_scale(&self) -> i32 {
        self.fonts.frame
    }

    pub fn set_frame_text_scale(&mut self, steps: i32) {
        let steps = steps.clamp(-MAX_TEXT_SCALE, MAX_TEXT_SCALE);
        if steps != self.fonts.frame {
            self.fonts.frame = steps;
            self.fonts.generation += 1;
        }
    }

    /// `buffer`'s text scale in steps (0 when it has none of its own).
    pub fn text_scale(&self, buffer: BufferId) -> i32 {
        self.fonts.buffers.get(&buffer).copied().unwrap_or(0)
    }

    pub fn set_text_scale(&mut self, buffer: BufferId, steps: i32) {
        let steps = steps.clamp(-MAX_TEXT_SCALE, MAX_TEXT_SCALE);
        let before = self.text_scale(buffer);
        if steps == 0 {
            self.fonts.buffers.remove(&buffer);
        } else {
            self.fonts.buffers.insert(buffer, steps);
        }
        if steps != before {
            self.fonts.generation += 1;
        }
        // Buffers that are gone take their scale with them.
        if self.fonts.buffers.len() > 64 {
            let live: Vec<BufferId> = self
                .fonts
                .buffers
                .keys()
                .copied()
                .filter(|b| self.buffer(*b).is_some())
                .collect();
            self.fonts.buffers.retain(|b, _| live.contains(b));
        }
    }

    /// A number that changes whenever the font, its size or a text scale does.
    pub fn font_generation(&self) -> u64 {
        self.fonts.generation
    }

    /// The monospaced families installed, for `set-font` to offer.
    pub fn font_families(&self) -> &[String] {
        &self.fonts.families
    }

    /// The front end says which monospaced families are installed.
    pub fn set_font_families(&mut self, families: Vec<String>) {
        self.fonts.families = families;
    }

    fn read_font_family(&mut self) -> Result<(), WireError> {
        let current = self.fonts.setting.family.clone();
        let mut candidates: Vec<Candidate> = self
            .fonts
            .families
            .iter()
            .map(|family| {
                if current.as_deref() == Some(family.as_str()) {
                    Candidate::annotated(family.clone(), "current")
                } else {
                    Candidate::new(family.clone())
                }
            })
            .collect();
        candidates.push(Candidate::annotated(
            "default",
            "Menlo, else SF Mono or Monaco",
        ));
        self.prompt(
            Prompt::call("Font family: ", |ed, family| {
                let family = (family != "default").then(|| family.to_owned());
                ed.set_font(FontSetting {
                    family,
                    ..ed.font().clone()
                });
                say_font(ed);
                Ok(AfterPrompt::Done)
            })
            .candidates(candidates)
            .sorted_by_use("fonts"),
        )
    }
}

/// The font's settings.
pub const FONT: &str = "font";
pub const FONT_SIZE: &str = "font-size";
pub const FONT_WEIGHT: &str = "font-weight";
pub const LINE_SPACING: &str = "line-spacing";

/// The family `font` names for the engine's own list.
const DEFAULT_FAMILY: &str = "default";

/// The weights by name, for `font-weight`.
const WEIGHT_NAMES: &[&str] = &[
    "thin",
    "hairline",
    "extralight",
    "extra-light",
    "ultralight",
    "light",
    "regular",
    "normal",
    "book",
    "medium",
    "semibold",
    "semi-bold",
    "demibold",
    "bold",
    "extrabold",
    "extra-bold",
    "heavy",
    "black",
];

/// A size in points as a setting's value: whole, or as a string with its fraction.
fn points_value(points: f32) -> Value {
    if points.fract() == 0.0 {
        Value::Int(points as i64)
    } else {
        Value::Str(points.to_string())
    }
}

/// One of the font's settings changed: the font the engine draws follows.
fn apply_font(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    // An init file's font wins over the session's, as its theme does (decision 0035).
    if ed.setting_origin_now(None).is_init() {
        ed.fonts.init_chose = true;
    }
    let setting = ed.font_from_settings();
    if setting != ed.fonts.setting {
        ed.fonts.setting = setting;
        ed.fonts.generation += 1;
        ed.note_session_change();
    }
    Ok(())
}

fn say_font(ed: &mut Editor) {
    let font = ed.font();
    let text = format!(
        "Font: {} {} pt, weight {}{}",
        font.family.as_deref().unwrap_or("default"),
        font.points,
        font.weight,
        if font.line_spacing > 0 {
            format!(", line spacing {}", font.line_spacing)
        } else {
            String::new()
        }
    );
    ed.set_message(text);
}

/// The text scale `now` moved `by` steps a prefix argument of times, computed in `i64` and
/// saturating, so no count wraps or overflows (spec/input/commands.md#R77); the setter clamps
/// it to the scale's range.
fn scaled(now: i32, by: i32, arg: Option<i64>) -> i32 {
    let steps = i64::from(now).saturating_add(i64::from(by).saturating_mul(arg.unwrap_or(1)));
    steps.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn say_scale(ed: &mut Editor, what: &str, steps: i32) {
    let text = if steps == 0 {
        format!("{what}: default size")
    } else {
        format!(
            "{what}: {steps:+} ({:.0}%)",
            100.0 * text_scale_factor(steps)
        )
    };
    ed.set_message(text);
}

pub(crate) fn install(ed: &mut Editor) {
    use crate::editor::GLOBAL_LAYER;
    use edom_protocol::Effect::Local;
    for (name, kind, default, doc) in [
        (
            FONT,
            SettingKind::Str,
            Value::Str(DEFAULT_FAMILY.to_owned()),
            "The font's family, or several separated by commas, each used for the characters \
             the ones before it lack (\"JetBrains Mono, JuliaMono\"). \"default\" is Menlo, \
             else SF Mono or Monaco. The session keeps it.",
        ),
        (
            FONT_SIZE,
            SettingKind::Number,
            Value::Int(DEFAULT_FONT_POINTS as i64),
            "The font's size in points, 4 to 200 (13.5 is written \"13.5\").",
        ),
        (
            FONT_WEIGHT,
            SettingKind::Or(&[SettingKind::Int, SettingKind::Choice(WEIGHT_NAMES)]),
            Value::Int(400),
            "The font's weight: 100 to 900, or a name (light, regular, medium, bold...).",
        ),
        (
            LINE_SPACING,
            SettingKind::Int,
            Value::Int(0),
            "The pixels added between lines (Emacs's line-spacing), 0 to 64.",
        ),
    ] {
        ed.define_core_setting(spec(name, kind, default, doc), Some(apply_font));
    }
    ed.define_command(
        Command::new(
            "set-font",
            Local,
            "Set the font: a family, then optionally a size in points and a weight (100 to 900, \
             or a name such as \"light\" or \"bold\"); the settings font, font-size and \
             font-weight. \"default\" is Menlo, else SF Mono or Monaco. Without \
             arguments, read a family with completion over the monospaced families installed. \
             The session keeps it. From an init file: (setopt font \"JuliaMono\").",
            here!(),
        )
        .run(|ed, inv| {
            let Some(first) = inv.args.first() else {
                return ed.read_font_family();
            };
            let Value::Str(_) = first else {
                return Err(bad(format!("set-font takes a family name, not {first:?}")));
            };
            // Each is checked before any is set.
            let mut changes = vec![(FONT, first.clone())];
            if let Some(size) = inv.args.get(1) {
                changes.push((FONT_SIZE, size.clone()));
            }
            if let Some(weight) = inv.args.get(2) {
                changes.push((FONT_WEIGHT, weight.clone()));
            }
            for (name, value) in &changes {
                let spec = ed.setting_spec(name).expect("a font setting");
                spec.check(value).map_err(bad)?;
            }
            for (name, value) in changes {
                ed.set_setting(name, value)?;
            }
            say_font(ed);
            Ok(())
        }),
    );
    for (alias, setting, doc) in [
        (
            "set-font-size",
            FONT_SIZE,
            "Set the font's size in points (a number, or a string such as \"13.5\"): the \
             setting font-size.",
        ),
        (
            "set-font-weight",
            FONT_WEIGHT,
            "Set the font's weight: 100 to 900, or a name (light, regular, medium, bold...); \
             the setting font-weight.",
        ),
        (
            "set-line-spacing",
            LINE_SPACING,
            "Set the pixels added between lines (Emacs's line-spacing), 0 to 64: the setting \
             line-spacing.",
        ),
    ] {
        ed.define_command(
            Command::new(alias, Local, doc, here!()).run(move |ed, inv| {
                let value = inv.args.first().cloned().unwrap_or_else(Value::nil);
                if value.is_nil() {
                    return Err(bad(format!("{alias} takes a value")));
                }
                ed.set_setting(setting, value)?;
                say_font(ed);
                Ok(())
            }),
        );
    }
    for (name, doc, by, keys) in [
        (
            "text-scale-increase",
            "Make this buffer's text larger by a step (1.2 times), in every window that \
             shows it. A prefix argument gives the steps.",
            1,
            &["C-x C-=", "C-x C-+"][..],
        ),
        (
            "text-scale-decrease",
            "Make this buffer's text smaller by a step.",
            -1,
            &["C-x C--"][..],
        ),
        (
            "text-scale-reset",
            "Draw this buffer's text at the frame's size again.",
            0,
            &["C-x C-0"][..],
        ),
    ] {
        let bindings: Vec<(&str, &str)> = keys.iter().map(|k| (GLOBAL_LAYER, *k)).collect();
        ed.define_command(Command::new(name, Local, doc, here!()).keys(&bindings).run(
            move |ed, inv| {
                let buffer = inv.buffer;
                let steps = match by {
                    0 => 0,
                    _ => scaled(ed.text_scale(buffer), by, inv.prefix_arg),
                };
                ed.set_text_scale(buffer, steps);
                let now = ed.text_scale(buffer);
                say_scale(ed, "Text scale", now);
                Ok(())
            },
        ));
    }
    for (name, doc, by, keys) in [
        (
            "global-text-scale-increase",
            "Make all text of the frame larger by a step: buffers, terminals, mode lines, the \
             minibuffer and popups. On a web page s-= zooms the page instead.",
            1,
            &["s-=", "s-+"][..],
        ),
        (
            "global-text-scale-decrease",
            "Make all text of the frame smaller by a step.",
            -1,
            &["s--"][..],
        ),
        (
            "global-text-scale-reset",
            "Draw the frame's text at the font's size again.",
            0,
            &["s-0"][..],
        ),
    ] {
        let bindings: Vec<(&str, &str)> = keys.iter().map(|k| (GLOBAL_LAYER, *k)).collect();
        ed.define_command(Command::new(name, Local, doc, here!()).keys(&bindings).run(
            move |ed, inv| {
                let steps = match by {
                    0 => 0,
                    _ => scaled(ed.frame_text_scale(), by, inv.prefix_arg),
                };
                ed.set_frame_text_scale(steps);
                let now = ed.frame_text_scale();
                say_scale(ed, "Frame text scale", now);
                Ok(())
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::KeyOutcome;

    fn run(ed: &mut Editor, command: &str, args: Vec<Value>) {
        let outcome = ed.run_command_with_args(command, None, args);
        assert!(
            matches!(outcome, KeyOutcome::Ran { .. }),
            "{command}: {outcome:?}"
        );
    }

    // spec: input/commands#R77
    #[test]
    fn a_huge_prefix_argument_scales_text_to_the_limit_without_wrapping() {
        let mut ed = Editor::new();
        ed.run_command("text-scale-increase", Some(i64::MAX));
        assert_eq!(ed.text_scale(1), MAX_TEXT_SCALE);
        // 2^32 + 1 truncated to i32 would be 1: a step up, not the limit down.
        ed.run_command("text-scale-decrease", Some((1 << 32) + 1));
        assert_eq!(ed.text_scale(1), -MAX_TEXT_SCALE);
        ed.run_command("global-text-scale-increase", Some(i64::MIN));
        assert_eq!(ed.frame_text_scale(), -MAX_TEXT_SCALE);
        assert_eq!(scaled(i32::MAX, 1, Some(i64::MAX)), i32::MAX);
        assert_eq!(scaled(0, -1, Some(i64::MIN)), i32::MAX);
    }

    #[test]
    fn the_font_is_set_by_command_and_said() {
        let mut ed = Editor::new();
        assert_eq!(*ed.font(), FontSetting::default());
        let before = ed.font_generation();
        run(
            &mut ed,
            "set-font",
            vec![
                Value::Str("JuliaMono".into()),
                Value::Str("13.5".into()),
                Value::Str("light".into()),
            ],
        );
        assert_eq!(ed.font().family.as_deref(), Some("JuliaMono"));
        assert_eq!(ed.font().points, 13.5);
        assert_eq!(ed.font().weight, 300);
        assert_ne!(ed.font_generation(), before);
        assert_eq!(ed.message(), Some("Font: JuliaMono 13.5 pt, weight 300"));
        run(&mut ed, "set-font-size", vec![Value::Int(16)]);
        run(&mut ed, "set-line-spacing", vec![Value::Int(3)]);
        run(&mut ed, "set-font-weight", vec![Value::Int(500)]);
        assert_eq!(ed.font().points, 16.0);
        assert_eq!(ed.font().line_spacing, 3);
        assert_eq!(ed.font().weight, 500);
        run(&mut ed, "set-font", vec![Value::Str("default".into())]);
        assert_eq!(ed.font().family, None);
        let bad = ed.run_command_with_args("set-font-weight", None, vec![Value::Str("x".into())]);
        assert!(matches!(bad, KeyOutcome::Failed { .. }));
    }

    #[test]
    fn set_font_offers_the_families_found() {
        let mut ed = Editor::new();
        ed.set_font_families(vec!["JuliaMono".into(), "Menlo".into()]);
        run(&mut ed, "set-font", vec![]);
        let names: Vec<String> = ed
            .minibuffer()
            .expect("a prompt")
            .candidates()
            .iter()
            .map(|c| c.text.clone())
            .collect();
        assert_eq!(names, ["JuliaMono", "Menlo", "default"]);
        run(&mut ed, "minibuffer-next-candidate", vec![]);
        run(&mut ed, "exit-minibuffer", vec![]);
        assert_eq!(ed.font().family.as_deref(), Some("Menlo"));
    }

    #[test]
    fn text_scales_per_buffer_and_for_the_frame() {
        let mut ed = Editor::new();
        let buffer = ed.current_buffer();
        run(&mut ed, "text-scale-increase", vec![]);
        run(&mut ed, "text-scale-increase", vec![]);
        assert_eq!(ed.text_scale(buffer), 2);
        assert_eq!(ed.message(), Some("Text scale: +2 (144%)"));
        run(&mut ed, "text-scale-decrease", vec![]);
        assert_eq!(ed.text_scale(buffer), 1);
        let other = ed.create_buffer("other");
        assert_eq!(ed.text_scale(other), 0, "per buffer");
        run(&mut ed, "text-scale-reset", vec![]);
        assert_eq!(ed.text_scale(buffer), 0);
        run(&mut ed, "global-text-scale-increase", vec![]);
        assert_eq!(ed.frame_text_scale(), 1);
        assert!((ed.font_points() - 14.0 * 1.2).abs() < 1e-4);
        run(&mut ed, "global-text-scale-reset", vec![]);
        assert_eq!(ed.font_points(), 14.0);
        for _ in 0..20 {
            run(&mut ed, "global-text-scale-decrease", vec![]);
        }
        assert_eq!(ed.frame_text_scale(), -MAX_TEXT_SCALE);
    }

    #[test]
    fn the_scale_keys_are_bound() {
        let ed = Editor::new();
        for (key, command) in [
            ("C-x C-=", "text-scale-increase"),
            ("C-x C--", "text-scale-decrease"),
            ("C-x C-0", "text-scale-reset"),
            ("s-=", "global-text-scale-increase"),
            ("s--", "global-text-scale-decrease"),
            ("s-0", "global-text-scale-reset"),
        ] {
            let seq: crate::KeySeq = key.parse().unwrap();
            assert_eq!(
                ed.describe_key(&seq).map(|d| d.command).as_deref(),
                Some(command),
                "{key}"
            );
        }
    }

    #[test]
    fn weights_read_by_name_and_number() {
        assert_eq!(parse_weight("Bold"), Some(700));
        assert_eq!(parse_weight("350"), Some(350));
        assert_eq!(parse_weight("heavyish"), None);
    }
}
