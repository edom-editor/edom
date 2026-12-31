//! Whether the program asked for a cursor shape (DECSCUSR, `CSI Ps SP q`).
//!
//! The library reports the shape to draw but not whether a program chose it: a program
//! that never asks gets the default block, as one that asks for a block does. edom draws a
//! full-screen program's own shape only when it asked for one (vim's bar in insert mode)
//! and its own insert-state bar otherwise (Claude Code, which asks for none); see
//! spec/platform/terminals.md R177. This scanner watches the bytes the program writes.

/// What the scanner is in the middle of, across writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Ground,
    /// After ESC.
    Escape,
    /// In a control sequence; [`ShapeRequests`] keeps its marker, intermediates and
    /// parameters.
    Csi,
}

/// The longest parameter text kept: enough for `1049` and DECSCUSR's digit; a longer one
/// is no sequence this scanner acts on.
const MAX_PARAMS: usize = 16;

#[derive(Debug, Clone, Default)]
pub(crate) struct ShapeRequests {
    state: State,
    private: bool,
    space: bool,
    bang: bool,
    params: Vec<u8>,
    asked: bool,
}

impl ShapeRequests {
    /// Whether the program's last word on the cursor's shape was a shape of its own: a
    /// DECSCUSR with 1 to 6 since the last reset (DECSCUSR 0 or none, a full reset, or the
    /// alternate screen entered or left, so that one program's choice does not outlive it).
    pub(crate) fn asked(&self) -> bool {
        self.asked
    }

    /// Read bytes the program wrote, in order; a sequence may be split across calls.
    pub(crate) fn scan(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        match self.state {
            State::Ground => {
                if b == 0x1b {
                    self.state = State::Escape;
                }
            }
            State::Escape => match b {
                b'[' => {
                    self.state = State::Csi;
                    self.private = false;
                    self.space = false;
                    self.bang = false;
                    self.params.clear();
                }
                // RIS: a full reset puts the default shape back.
                b'c' => {
                    self.asked = false;
                    self.state = State::Ground;
                }
                0x1b => {}
                _ => self.state = State::Ground,
            },
            State::Csi => match b {
                b'?' if self.params.is_empty() && !self.private => self.private = true,
                b'0'..=b'9' | b';' => {
                    if self.params.len() < MAX_PARAMS {
                        self.params.push(b);
                    }
                }
                b' ' => self.space = true,
                b'!' => self.bang = true,
                0x40..=0x7e => {
                    self.final_byte(b);
                    self.state = State::Ground;
                }
                0x1b => self.state = State::Escape,
                // Other intermediates and controls: not a sequence acted on here.
                _ if (0x20..=0x3f).contains(&b) => {}
                _ => self.state = State::Ground,
            },
        }
    }

    fn final_byte(&mut self, b: u8) {
        let params = std::str::from_utf8(&self.params).unwrap_or("");
        match (b, self.private, self.space, self.bang) {
            // DECSCUSR: 0 (or nothing) is the default, 1 to 6 a shape.
            (b'q', false, true, false) => {
                self.asked = matches!(params.parse::<u8>(), Ok(1..=6));
            }
            // DECSTR, a soft reset (`CSI ! p`).
            (b'p', false, false, true) => self.asked = false,
            // The alternate screen entered or left (1049, 1047, 47).
            (b'h' | b'l', true, false, false)
                if params
                    .split(';')
                    .any(|p| matches!(p, "1049" | "1047" | "47")) =>
            {
                self.asked = false;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(bytes: &[&[u8]]) -> bool {
        let mut s = ShapeRequests::default();
        for b in bytes {
            s.scan(b);
        }
        s.asked()
    }

    // spec: platform/terminals#R177
    #[test]
    fn a_shape_asked_for_is_seen_and_the_default_is_not() {
        assert!(!after(&[b"hello \x1b[?1049h\x1b[?25h text"]));
        assert!(after(&[b"\x1b[?1049h\x1b[6 q"]));
        assert!(after(&[b"\x1b[2 q"]));
        assert!(!after(&[b"\x1b[6 q", b"\x1b[0 q"]));
        assert!(!after(&[b"\x1b[6 q", b"\x1b[ q"]));
        // Split across writes.
        assert!(after(&[b"\x1b", b"[", b"5", b" ", b"q"]));
        // Not DECSCUSR: no space, a private marker, an out-of-range shape.
        assert!(!after(&[b"\x1b[5q"]));
        assert!(!after(&[b"\x1b[?5 q"]));
        assert!(!after(&[b"\x1b[9 q"]));
    }

    // spec: platform/terminals#R177
    #[test]
    fn a_reset_or_the_alternate_screen_forgets_the_shape() {
        assert!(!after(&[b"\x1b[6 q", b"\x1b[?1049l"]));
        assert!(!after(&[b"\x1b[6 q", b"\x1b[?1049h"]));
        assert!(after(&[b"\x1b[?1049h", b"\x1b[6 q"]));
        assert!(!after(&[b"\x1b[6 q", b"\x1bc"]));
        assert!(!after(&[b"\x1b[6 q", b"\x1b[!p"]));
        assert!(after(&[b"\x1b[6 q", b"\x1b[p"]));
        assert!(!after(&[b"\x1b[6 q", b"\x1b[?47l"]));
        // Another private mode leaves it.
        assert!(after(&[b"\x1b[6 q", b"\x1b[?25l\x1b[?2004h"]));
    }
}
