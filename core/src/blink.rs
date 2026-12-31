//! The blinking cursor: Emacs's `blink-cursor-mode` and its settings.
//!
//! The core keeps only whether the mode is on and the settings, and answers
//! [`Editor::blink_cursor`]. The front end owns the clock: it starts the pause again at
//! each key, click or scroll and asks [`BlinkCursor::phase`] whether the cursor is lit at
//! a given instant and when that next changes. See `docs/spec/engine/rendering.md` (R90).

use std::time::{Duration, Instant};

use edom_protocol::Value;

use crate::editor::Editor;
use crate::here;
use crate::package::SettingKind;
use crate::settings::spec;

/// The global mode that makes the cursor blink.
pub const BLINK_CURSOR_MODE: &str = "blink-cursor-mode";
/// How long the cursor stays lit, and then dark, in each blink, in seconds.
pub const BLINK_CURSOR_INTERVAL: &str = "blink-cursor-interval";
/// How long after a key the cursor starts blinking, in seconds.
pub const BLINK_CURSOR_DELAY: &str = "blink-cursor-delay";
/// How many blinks before the cursor stays lit; 0 or less blinks for as long as nothing is
/// typed.
pub const BLINK_CURSOR_BLINKS: &str = "blink-cursor-blinks";

/// Neither the interval nor the delay is shorter than this, so a setting of 0 does not
/// ask for a frame at every turn of the event loop.
pub const MIN_BLINK: Duration = Duration::from_millis(50);
/// Nor longer than a day: `Instant + Duration` stays far from overflowing.
pub const MAX_BLINK: Duration = Duration::from_secs(24 * 60 * 60);

/// How the cursor blinks, when `blink-cursor-mode` is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlinkCursor {
    /// Each lit and each dark spell.
    pub interval: Duration,
    /// The time from the last key to the first dark spell.
    pub delay: Duration,
    /// The blinks (a dark spell and the lit one after it) before the cursor stays lit;
    /// `None` for no end.
    pub blinks: Option<u32>,
}

impl Default for BlinkCursor {
    /// Emacs's defaults: half a second each, ten blinks.
    fn default() -> BlinkCursor {
        BlinkCursor {
            interval: Duration::from_millis(500),
            delay: Duration::from_millis(500),
            blinks: Some(10),
        }
    }
}

/// Whether the cursor is lit at an instant, and when that next changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlinkPhase {
    pub lit: bool,
    /// `None` once the blinks are over: the cursor stays lit until the next key.
    pub next: Option<Instant>,
}

impl BlinkCursor {
    /// The phase at `now` of a cursor whose pause started at `from` (the last key, click
    /// or scroll). Before `from` the cursor is lit. The cursor is dark during spells
    /// `0, 2, 4, ...` after the delay, and lit during the others.
    pub fn phase(&self, from: Instant, now: Instant) -> BlinkPhase {
        let start = from + self.delay;
        if now < start {
            return BlinkPhase {
                lit: true,
                next: Some(start),
            };
        }
        let interval = self.interval.as_nanos().max(1);
        let spell = (now - start).as_nanos() / interval;
        if let Some(blinks) = self.blinks {
            // The last lit spell lasts: nothing changes after it starts.
            let spells = 2 * u128::from(blinks);
            if spell + 1 >= spells {
                return BlinkPhase {
                    lit: spell % 2 == 1 || spell >= spells,
                    next: None,
                };
            }
        }
        // `spell` is below 2 * u32::MAX when bounded; unbounded, the instant is far past
        // any that could overflow only after centuries of idling, so saturate.
        let next = u32::try_from(spell + 1)
            .ok()
            .and_then(|n| start.checked_add(self.interval.checked_mul(n)?));
        BlinkPhase {
            lit: spell % 2 == 1,
            next,
        }
    }
}

/// Whether the cursor blinks; on by default, as in Emacs on a graphical display.
#[derive(Debug)]
pub(crate) struct BlinkState {
    pub on: bool,
}

impl Default for BlinkState {
    fn default() -> BlinkState {
        BlinkState { on: true }
    }
}

impl Editor {
    /// How the cursor blinks, or `None` while `blink-cursor-mode` is off. A few lookups:
    /// a front end asks after each key and tick.
    pub fn blink_cursor(&self) -> Option<BlinkCursor> {
        if !self.blink.on {
            return None;
        }
        let defaults = BlinkCursor::default();
        let blinks = match self.setting_value(BLINK_CURSOR_BLINKS) {
            Some(Value::Int(n)) if n > 0 => Some(u32::try_from(n).unwrap_or(u32::MAX)),
            Some(Value::Int(_)) => None,
            _ => defaults.blinks,
        };
        Some(BlinkCursor {
            interval: seconds(self.setting_value(BLINK_CURSOR_INTERVAL), defaults.interval),
            delay: seconds(self.setting_value(BLINK_CURSOR_DELAY), defaults.delay),
            blinks,
        })
    }
}

/// A number of seconds, whole or written as a decimal string (as `auto-save-timeout`),
/// between [`MIN_BLINK`] and [`MAX_BLINK`]; `default` when it is not a number.
fn seconds(value: Option<Value>, default: Duration) -> Duration {
    let secs = match value {
        Some(Value::Int(n)) => n as f64,
        Some(Value::Str(s)) => match s.trim().parse::<f64>() {
            Ok(secs) if secs.is_finite() => secs,
            _ => return default,
        },
        _ => return default,
    };
    Duration::from_secs_f64(secs.clamp(MIN_BLINK.as_secs_f64(), MAX_BLINK.as_secs_f64()))
}

pub(crate) fn install(ed: &mut Editor) {
    let mode = crate::mode::Mode::new(
        BLINK_CURSOR_MODE,
        "Toggle blink-cursor-mode: the cursor of the window keys go to blinks, so it is easy \
         to find, as Emacs's does. It starts blink-cursor-delay seconds after the last key, \
         click or scroll, blinks blink-cursor-blinks times and then stays lit. It blinks \
         only while edom has the keyboard. On by default.",
        here!(),
    )
    .global_state(
        |ed| ed.blink.on,
        |ed, on| {
            ed.blink.on = on;
            Ok(())
        },
    )
    .message(|_, _, on| {
        if on {
            "Blink-Cursor mode enabled"
        } else {
            "Blink-Cursor mode disabled"
        }
        .to_owned()
    });
    ed.define_mode(mode).expect("blink-cursor-mode is a mode");
    for (name, kind, default, doc) in [
        (
            BLINK_CURSOR_INTERVAL,
            SettingKind::Number,
            Value::Str("0.5".to_owned()),
            "How long the blinking cursor stays lit, and then dark, in seconds (Emacs's \
             blink-cursor-interval): 0.05 to 86400; 0.5 is written \"0.5\".",
        ),
        (
            BLINK_CURSOR_DELAY,
            SettingKind::Number,
            Value::Str("0.5".to_owned()),
            "How long after the last key, click or scroll the cursor starts blinking, in \
             seconds (Emacs's blink-cursor-delay): 0.05 to 86400.",
        ),
        (
            BLINK_CURSOR_BLINKS,
            SettingKind::Int,
            Value::Int(10),
            "How many times the cursor blinks before it stays lit (Emacs's \
             blink-cursor-blinks); 0 or less blinks until the next key.",
        ),
    ] {
        ed.define_core_setting(spec(name, kind, default, doc), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    // spec: engine/rendering#R90
    #[test]
    fn the_cursor_is_lit_then_blinks_then_stays_lit() {
        let blink = BlinkCursor {
            interval: ms(500),
            delay: ms(300),
            blinks: Some(2),
        };
        let t0 = Instant::now();
        let at = |n| blink.phase(t0, t0 + ms(n));
        assert_eq!(
            at(0),
            BlinkPhase {
                lit: true,
                next: Some(t0 + ms(300))
            }
        );
        assert_eq!(
            at(299),
            BlinkPhase {
                lit: true,
                next: Some(t0 + ms(300))
            }
        );
        assert_eq!(
            at(300),
            BlinkPhase {
                lit: false,
                next: Some(t0 + ms(800))
            }
        );
        assert_eq!(
            at(800),
            BlinkPhase {
                lit: true,
                next: Some(t0 + ms(1300))
            }
        );
        assert_eq!(
            at(1300),
            BlinkPhase {
                lit: false,
                next: Some(t0 + ms(1800))
            }
        );
        assert_eq!(
            at(1799),
            BlinkPhase {
                lit: false,
                next: Some(t0 + ms(1800))
            }
        );
        // The last lit spell lasts: no wake-up for a change nobody would see.
        assert_eq!(
            at(1800),
            BlinkPhase {
                lit: true,
                next: None
            }
        );
        assert_eq!(
            at(2300),
            BlinkPhase {
                lit: true,
                next: None
            }
        );
        assert_eq!(
            at(100_000),
            BlinkPhase {
                lit: true,
                next: None
            }
        );
    }

    // spec: engine/rendering#R90
    #[test]
    fn without_an_end_it_blinks_on() {
        let blink = BlinkCursor {
            blinks: None,
            ..BlinkCursor::default()
        };
        let t0 = Instant::now();
        let late = blink.phase(t0, t0 + Duration::from_secs(3600) + ms(500));
        assert!(!late.lit);
        assert_eq!(late.next, Some(t0 + Duration::from_secs(3600) + ms(1000)));
        // An instant before the pause began is in the pause.
        assert!(blink.phase(t0 + ms(10), t0).lit);
    }
}
