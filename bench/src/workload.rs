//! Synthetic keystroke workloads. They are built before the measurement loop starts, so the loop
//! itself only reads a slice.

use edom_core::{KeyChord, KeySeq, NamedKey};

/// What a keystroke is, for splitting the latency distribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// Handled by a native command: self-insert, newline, cursor motion.
    Native,
    /// A chord that only extends a pending key sequence (`C-c` of `C-c u`).
    Prefix,
    /// The chord that completes a Lisp-bound sequence and triggers the `invoke`.
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub chord: KeyChord,
    pub kind: KeyKind,
    /// The chords of one command invocation share a group, so the runner can hold back or skip
    /// the invocation as a unit.
    pub group: Option<u32>,
}

/// The text the workloads type: prose and code, about 60 characters a line, with blank lines.
/// No tabs: `TAB` is a named key, not a self-inserting character.
pub const CORPUS: &str = concat!(
    "The quick brown fox jumps over the lazy dog, twice, and then\n",
    "stops to think about what an editor ought to do with a key.\n",
    "\n",
    "(define (upcase-word-at-point)\n",
    "  (let* ([end (point)] [start (word-start end)])\n",
    "    (replace-region start end (string-upcase (text start end)))))\n",
    "\n",
    "Every buffer, page and app interface is a node in one tree;\n",
    "every edit is a transaction, whoever made it: user, Lisp or page.\n",
    "fn handle_key(&mut self, chord: KeyChord) -> KeyOutcome {\n",
    "    self.pending.push(chord);\n",
    "    match self.lookup(&self.pending) { Some(c) => self.run(c), None => wait() }\n",
    "}\n",
    "\n",
    "Input never blocks. The loop owns the frame budget; 8 ms is the\n",
    "limit for p99, and a café-grade λ should not be able to break it.\n",
    "TODO: measure, don't guess -- numbers go in docs/design/measurements.md!\n",
);

/// The chord that types `c`: `RET` for a newline, the character itself otherwise.
pub fn chord_for(c: char) -> KeyChord {
    match c {
        '\n' => KeyChord::named(NamedKey::Return),
        c => KeyChord::char(c),
    }
}

fn native(chord: KeyChord, group: Option<u32>) -> Step {
    Step {
        chord,
        kind: KeyKind::Native,
        group,
    }
}

/// `n` self-insert and newline keystrokes, cycling through [`CORPUS`].
pub fn typing(n: usize) -> Vec<Step> {
    CORPUS
        .chars()
        .cycle()
        .take(n)
        .map(|c| native(chord_for(c), None))
        .collect()
}

/// `n` keystrokes of typing with a Lisp-bound key sequence after roughly every `every` typed
/// characters, always right after the last letter of a word, so a word command has something
/// to act on. The sequences in `commands` are used in rotation.
pub fn with_commands(n: usize, commands: &[KeySeq], every: usize) -> Vec<Step> {
    if commands.is_empty() {
        return typing(n);
    }
    let chars: Vec<char> = CORPUS.chars().collect();
    let mut steps = Vec::with_capacity(n);
    let mut since_command = 0;
    let mut groups = 0u32;
    let mut i = 0;
    while steps.len() < n {
        let c = chars[i % chars.len()];
        let next = chars[(i + 1) % chars.len()];
        i += 1;
        steps.push(native(chord_for(c), None));
        since_command += 1;
        let word_end = c.is_alphanumeric() && !next.is_alphanumeric();
        if since_command < every.max(1) || !word_end {
            continue;
        }
        let chords = commands[groups as usize % commands.len()].chords();
        if steps.len() + chords.len() > n {
            continue;
        }
        groups += 1;
        let group = Some(groups);
        for (k, chord) in chords.iter().enumerate() {
            let kind = if k + 1 == chords.len() {
                KeyKind::Command
            } else {
                KeyKind::Prefix
            };
            steps.push(Step {
                chord: *chord,
                kind,
                group,
            });
        }
        since_command = 0;
    }
    steps
}

/// `lines` lines of [`CORPUS`] text, each ending in a newline.
pub fn prefill_text(lines: usize) -> String {
    let mut text = String::new();
    for line in CORPUS.lines().cycle().take(lines) {
        text.push_str(line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use edom_core::Editor;

    #[test]
    fn typing_reproduces_the_corpus_through_the_editor() {
        let n = CORPUS.chars().count() + 10;
        let steps = typing(n);
        assert_eq!(steps.len(), n);
        let mut editor = Editor::new();
        for step in &steps {
            assert_eq!(step.kind, KeyKind::Native);
            editor.handle_key(step.chord);
        }
        let expected: String = CORPUS.chars().cycle().take(n).collect();
        assert_eq!(editor.text(), expected);
    }

    #[test]
    fn every_corpus_character_is_a_key() {
        for c in CORPUS.chars() {
            assert!(c == '\n' || !c.is_control(), "{c:?} is not typeable");
            let chord = chord_for(c);
            assert!(
                chord.text() == Some(c) || (c == '\n' && chord.text().is_none()),
                "{c:?}"
            );
        }
    }

    #[test]
    fn commands_are_interleaved_at_word_ends() {
        let upcase: KeySeq = "C-c u".parse().unwrap();
        let other: KeySeq = "C-c s".parse().unwrap();
        let steps = with_commands(500, &[upcase.clone(), other.clone()], 20);
        assert_eq!(steps.len(), 500);
        let commands: Vec<usize> = (0..steps.len())
            .filter(|i| steps[*i].kind == KeyKind::Command)
            .collect();
        assert!(commands.len() >= 10, "{} commands", commands.len());
        for (n, at) in commands.iter().enumerate() {
            let at = *at;
            let expected = if n % 2 == 0 { &upcase } else { &other };
            assert_eq!(steps[at].chord, expected.chords()[1]);
            assert_eq!(steps[at - 1].chord, expected.chords()[0]);
            assert_eq!(steps[at - 1].kind, KeyKind::Prefix);
            let group = steps[at].group;
            assert_eq!(group, Some(n as u32 + 1));
            assert_eq!(steps[at - 1].group, group);
            // The key before the group typed the last letter of a word, and typing resumes
            // right after it.
            assert!(steps[at - 2]
                .chord
                .text()
                .is_some_and(char::is_alphanumeric));
            assert_eq!(steps[at - 2].group, None);
            assert_eq!(steps[at + 1].group, None);
            assert_eq!(steps[at + 1].kind, KeyKind::Native);
        }
        for pair in commands.windows(2) {
            assert!(pair[1] - pair[0] >= 20 + 2, "commands too close: {pair:?}");
        }
    }

    #[test]
    fn a_command_group_is_never_cut_off() {
        let upcase: KeySeq = "C-c u".parse().unwrap();
        for n in 0..120 {
            let steps = with_commands(n, std::slice::from_ref(&upcase), 5);
            assert_eq!(steps.len(), n);
            if let Some(last) = steps.last() {
                assert_ne!(last.kind, KeyKind::Prefix, "n = {n}");
            }
        }
        assert_eq!(with_commands(50, &[], 5), typing(50));
    }

    #[test]
    fn prefill_has_the_requested_number_of_lines() {
        assert_eq!(prefill_text(0), "");
        let text = prefill_text(1000);
        assert_eq!(text.lines().count(), 1000);
        assert!(text.ends_with('\n'));
    }
}
