//! A key edom repeats itself while it is held (EV-0017): the system's repeats of it are
//! dropped and the chord is sent again on edom's own timer. A key whose press changed the
//! evil state, a prompt or the current buffer is not repeated, and a key is known by its
//! place on the keyboard when it comes up, whatever the modifiers are then (EV-0023).

use std::time::{Duration, Instant};

use petra::edom_core::{KeyChord, KeyRepeat, RepeatContext};
use winit::keyboard::PhysicalKey;

/// The least time between two repeats (R67).
const MIN_GAP: Duration = Duration::from_millis(1);

/// How long the system's own repeats of the held key may stop arriving, once they have
/// been arriving, before edom's repeat stops too: longer than the slowest repeat macOS
/// offers (1.8 s). They stop when a key-up was lost: the machine slept, the screen locked,
/// the session was switched away (spec/input/keymaps.md#R103).
pub const SYSTEM_SILENCE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy)]
struct Held {
    chord: KeyChord,
    /// The key on the keyboard, when the window system said which.
    physical: Option<PhysicalKey>,
    /// The editor's context after the first press, which each repeat needs unchanged.
    context: RepeatContext,
    at: Instant,
    /// When the system last repeated the key (repeats edom drops), if it has.
    system_seen: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct HeldKey {
    held: Option<Held>,
}

impl HeldKey {
    /// A key went down; `system_repeat` says it is the system repeating it. Returns whether
    /// the press is to be handled: a system repeat of the key edom repeats is not.
    pub fn pressed(&mut self, chord: KeyChord, system_repeat: bool, now: Instant) -> bool {
        if system_repeat {
            if let Some(held) = self.held.as_mut().filter(|held| held.chord == chord) {
                held.system_seen = Some(now);
                return false;
            }
        }
        self.held = None;
        true
    }

    /// After a first press was handled: repeat it with `repeat`, if the editor wants it.
    /// `physical` is the key on the keyboard and `context` the editor's after the press.
    pub fn start(
        &mut self,
        chord: KeyChord,
        physical: Option<PhysicalKey>,
        context: RepeatContext,
        now: Instant,
        repeat: Option<KeyRepeat>,
    ) {
        // See spec/shell/app#R66.
        // A delay that overflows the clock is no repeat, never a panic.
        self.held = repeat.and_then(|r| {
            Some(Held {
                chord,
                physical,
                context,
                at: now.checked_add(r.delay)?,
                system_seen: None,
            })
        });
    }

    /// A key came up. It is the held one if it is the same key on the keyboard; without
    /// that, if it reads the same without modifiers. Shift let go first turns `V` into `v`
    /// and `:` into `;`, so the chord alone does not say.
    pub fn released(&mut self, chord: KeyChord, physical: Option<PhysicalKey>) {
        let Some(held) = self.held else {
            return;
        };
        let same = match (held.physical, physical) {
            (Some(a), Some(b)) => a == b,
            _ => held.chord.key == chord.key,
        };
        if same {
            self.held = None;
        }
    }

    pub fn clear(&mut self) {
        self.held = None;
    }

    /// The key held, if edom is repeating one, and the context its repeats need.
    pub fn chord(&self) -> Option<(KeyChord, RepeatContext)> {
        self.held.map(|held| (held.chord, held.context))
    }

    /// When the next repeat is due.
    pub fn deadline(&self) -> Option<Instant> {
        self.held.map(|held| held.at)
    }

    /// The chord to send at `now`, if a repeat is due. `repeat` is the setting if the editor
    /// still wants the key repeated (`None` stops it). Late wake-ups do not bunch repeats up:
    /// the next is at least half an interval after this one.
    pub fn due(&mut self, now: Instant, repeat: Option<KeyRepeat>) -> Option<KeyChord> {
        let held = self.held?;
        if now < held.at {
            return None;
        }
        // See spec/input/keymaps.md#R103.
        // The system stopped repeating the key: its key-up was lost.
        if held
            .system_seen
            .is_some_and(|seen| now.saturating_duration_since(seen) > SYSTEM_SILENCE)
        {
            self.held = None;
            return None;
        }
        let Some(repeat) = repeat else {
            self.held = None;
            return None;
        };
        // See spec/shell/app#R66.
        // See spec/shell/app#R67.
        // An interval of 0 is 1 ms, and no two repeats are less than 1 ms apart: at most
        // 1,000 a second. An instant past the clock's end stops the repeat.
        let interval = repeat.interval.max(MIN_GAP);
        let next = held
            .at
            .checked_add(interval)
            .zip(now.checked_add((interval / 2).max(MIN_GAP)))
            .map(|(a, b)| a.max(b));
        self.held = next.map(|at| Held { at, ..held });
        Some(held.chord)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use petra::edom_core::Editor;
    use winit::keyboard::KeyCode;

    const R: KeyRepeat = KeyRepeat::from_millis(180, 20);

    fn context() -> RepeatContext {
        Editor::new().repeat_context()
    }

    // spec: shell/app#R44
    #[test]
    fn a_held_key_repeats_after_the_delay_then_every_interval_and_stops_when_released() {
        let t0 = Instant::now();
        let j = KeyChord::char('j');
        let mut held = HeldKey::default();
        assert!(held.pressed(j, false, t0));
        held.start(j, None, context(), t0, Some(R));
        assert_eq!(held.deadline(), Some(t0 + Duration::from_millis(180)));
        assert_eq!(held.due(t0 + Duration::from_millis(100), Some(R)), None);
        let ms = |n| t0 + Duration::from_millis(n);
        assert_eq!(held.due(ms(180), Some(R)), Some(j));
        assert_eq!(held.due(ms(190), Some(R)), None);
        assert_eq!(held.due(ms(200), Some(R)), Some(j));
        // The system's own repeats of the key are dropped; another key is not.
        assert!(!held.pressed(j, true, t0));
        held.released(KeyChord::char('k'), None);
        assert!(held.deadline().is_some());
        held.released(j, None);
        assert_eq!(held.deadline(), None);
        assert!(
            held.pressed(j, true, t0),
            "with nothing held, a system repeat is handled"
        );
    }

    /// `V` (Shift and v) comes up as `v` when Shift is let go first: the key on the
    /// keyboard says it is the held one.
    // spec: shell/app#R44
    #[test]
    fn a_shifted_key_is_released_by_its_place_on_the_keyboard() {
        let t0 = Instant::now();
        let v = Some(PhysicalKey::Code(KeyCode::KeyV));
        let mut held = HeldKey::default();
        held.start(KeyChord::char('V'), v, context(), t0, Some(R));
        held.released(KeyChord::char('j'), Some(PhysicalKey::Code(KeyCode::KeyJ)));
        assert!(held.deadline().is_some());
        held.released(KeyChord::char('v'), v);
        assert_eq!(held.deadline(), None);
        // `:` is Shift and `;`.
        let semicolon = Some(PhysicalKey::Code(KeyCode::Semicolon));
        held.start(KeyChord::char(':'), semicolon, context(), t0, Some(R));
        held.released(KeyChord::char(';'), semicolon);
        assert_eq!(held.deadline(), None);
    }

    // spec: shell/app#R44
    #[test]
    fn a_late_wake_up_sends_one_repeat_not_a_burst() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut held = HeldKey::default();
        held.start(KeyChord::char('w'), None, context(), t0, Some(R));
        assert!(held.due(ms(400), Some(R)).is_some());
        assert_eq!(held.due(ms(401), Some(R)), None, "no catching up");
        assert_eq!(held.deadline(), Some(ms(410)));
    }

    // spec: shell/app#R66
    // spec: shell/app#R67
    #[test]
    fn a_zero_or_huge_repeat_neither_floods_nor_panics() {
        let t0 = Instant::now();
        let zero = KeyRepeat::from_millis(0, 0);
        let mut held = HeldKey::default();
        held.start(KeyChord::char('j'), None, context(), t0, Some(zero));
        let mut sent = 0;
        let mut now = t0;
        // A loop turn every 100 microseconds for a second.
        for _ in 0..10_000 {
            if held.due(now, Some(zero)).is_some() {
                sent += 1;
            }
            now += Duration::from_micros(100);
        }
        assert!((1..=1_000).contains(&sent), "{sent} repeats in a second");
        let huge = KeyRepeat {
            delay: Duration::MAX,
            interval: Duration::MAX,
        };
        held.start(KeyChord::char('j'), None, context(), t0, Some(huge));
        assert_eq!(held.deadline(), None, "a delay past the clock is no repeat");
        let late = KeyRepeat {
            delay: Duration::ZERO,
            interval: Duration::MAX,
        };
        held.start(KeyChord::char('j'), None, context(), t0, Some(late));
        assert!(held.due(t0, Some(late)).is_some());
        assert_eq!(held.deadline(), None, "the next repeat is past the clock");
    }

    // spec: input/keymaps#R103
    #[test]
    fn the_repeat_stops_when_the_systems_own_repeats_stop_arriving() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let x = KeyChord::char('x');
        let mut held = HeldKey::default();
        assert!(held.pressed(x, false, t0));
        held.start(x, None, context(), t0, Some(R));
        // The system repeats it as long as it is down: edom's repeat goes on.
        assert!(!held.pressed(x, true, ms(500)));
        assert_eq!(held.due(ms(600), Some(R)), Some(x));
        assert!(!held.pressed(x, true, ms(700)));
        // Then nothing more from the system (the machine slept with the key down): stopped.
        let late = ms(700) + SYSTEM_SILENCE + Duration::from_millis(1);
        assert_eq!(held.due(late, Some(R)), None);
        assert_eq!(held.deadline(), None);
        // With the system's repeat off (none ever seen), edom's own goes on.
        held.start(x, None, context(), t0, Some(R));
        assert_eq!(held.due(ms(10_000), Some(R)), Some(x));
    }

    // spec: shell/app#R44
    #[test]
    fn the_repeat_stops_when_the_editor_no_longer_wants_it() {
        let t0 = Instant::now();
        let mut held = HeldKey::default();
        held.start(KeyChord::char('x'), None, context(), t0, Some(R));
        assert_eq!(held.due(t0 + Duration::from_millis(200), None), None);
        assert_eq!(held.deadline(), None);
        // Off: nothing starts.
        held.start(KeyChord::char('x'), None, context(), t0, None);
        assert_eq!(held.deadline(), None);
    }
}
